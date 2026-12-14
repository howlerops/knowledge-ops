//! [`LocalStt`]: whisper.cpp on a ggml model file.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ko_models::{ModelError, ProviderInfo, SpeechToText, Transcript, TranscriptSegment};
use tokio::sync::watch;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

use crate::audio::{self, SAMPLE_RATE};
use crate::gate::{Priority, SpeechGate};
use crate::limits::{self, TimeLimit};
use crate::{audio_error, is_non_speech};

/// whisper.cpp returns no segment for less than a second of audio: shorter input is padded with
/// silence to this many samples.
const MIN_SAMPLES: usize = (SAMPLE_RATE as usize) * 11 / 10;

#[derive(Clone)]
enum Load {
    NotStarted,
    Loading,
    Ready(Arc<WhisperContext>),
    Failed(String),
}

struct Inner {
    path: PathBuf,
    model: String,
    load: watch::Sender<Load>,
    started: AtomicBool,
    gate: SpeechGate,
    threads: usize,
    load_wait: Duration,
    queue_wait: Duration,
    decode_timeout: Duration,
    ffmpeg: Option<PathBuf>,
    time_limit: TimeLimit,
    window: Duration,
    max_audio: Duration,
}

/// Sound read by whisper.cpp in one run; the gate is given up between windows (spec 0216).
const DEFAULT_WINDOW: Duration = Duration::from_secs(120);

/// The most sound decoded for one call (spec 0216): 30 minutes is about 115 MB of samples.
const DEFAULT_MAX_AUDIO: Duration = Duration::from_secs(30 * 60);

/// whisper.cpp speech-to-text on the ggml model at a path. Cheap to clone (shared state).
#[derive(Clone)]
pub struct LocalStt {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for LocalStt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalStt")
            .field("model", &self.inner.model)
            .field("threads", &self.inner.threads)
            .field("loaded", &self.is_loaded())
            .field("ffmpeg", &self.inner.ffmpeg.is_some())
            .finish()
    }
}

fn install_log_hooks() {
    static ONCE: Once = Once::new();
    // whisper.cpp and ggml log to stderr by default; this sends them to `tracing` instead.
    ONCE.call_once(whisper_rs::install_logging_hooks);
}

fn default_threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

impl LocalStt {
    /// The model at `path` (not loaded yet: see [`LocalStt::start_loading`] and
    /// [`LocalStt::load_when`]). `ffmpeg` is looked up on `PATH` once, here.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let model = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "whisper".to_owned());
        let (load, _) = watch::channel(Load::NotStarted);
        Self {
            inner: Arc::new(Inner {
                path,
                model,
                load,
                started: AtomicBool::new(false),
                gate: SpeechGate::new(),
                threads: default_threads(),
                load_wait: Duration::from_secs(60),
                queue_wait: Duration::from_secs(120),
                decode_timeout: Duration::from_secs(60),
                ffmpeg: audio::find_ffmpeg(),
                time_limit: TimeLimit::default(),
                window: DEFAULT_WINDOW,
                max_audio: DEFAULT_MAX_AUDIO,
            }),
        }
    }

    fn with(mut self, f: impl FnOnce(&mut Inner)) -> Self {
        // Settings are made before the value is shared; a shared one is left as it is.
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            f(inner);
        }
        self
    }

    /// Threads whisper.cpp uses (default: the cores the process may use).
    pub fn with_threads(self, threads: usize) -> Self {
        self.with(|i| i.threads = threads.max(1))
    }

    /// How long a transcription waits for the model to finish loading (default 60 s).
    pub fn with_load_wait(self, wait: Duration) -> Self {
        self.with(|i| i.load_wait = wait)
    }

    /// How long live speech waits for the one before it (default 120 s). Work for a job waits
    /// as long as it takes: it is behind live speech, never in its way (spec 0216).
    pub fn with_queue_wait(self, wait: Duration) -> Self {
        self.with(|i| i.queue_wait = wait)
    }

    /// The time one recording may take, by its length (default: 30 s plus 1.5 s per second of
    /// sound, at most 30 minutes). Past it the call ends with 504.
    pub fn with_time_limit(self, limit: TimeLimit) -> Self {
        self.with(|i| i.time_limit = limit)
    }

    /// The sound whisper.cpp reads in one run (default 2 minutes, at least 1 s).
    pub fn with_window(self, window: Duration) -> Self {
        self.with(|i| i.window = window.max(Duration::from_secs(1)))
    }

    /// The most sound decoded for one call (default 30 minutes); longer is refused with 413.
    pub fn with_max_audio(self, max: Duration) -> Self {
        self.with(|i| i.max_audio = max)
    }

    /// The gate one transcription at a time goes through (shared with clones).
    pub fn gate(&self) -> &SpeechGate {
        &self.inner.gate
    }

    /// The longest `ffmpeg` may take to decode one recording (default 60 s).
    pub fn with_decode_timeout(self, timeout: Duration) -> Self {
        self.with(|i| i.decode_timeout = timeout)
    }

    /// The `ffmpeg` to decode containers other than WAV with (`None`: WAV only).
    pub fn with_ffmpeg(self, ffmpeg: Option<PathBuf>) -> Self {
        self.with(|i| i.ffmpeg = ffmpeg)
    }

    pub fn model_path(&self) -> &Path {
        &self.inner.path
    }

    pub fn threads(&self) -> usize {
        self.inner.threads
    }

    pub fn has_ffmpeg(&self) -> bool {
        self.inner.ffmpeg.is_some()
    }

    pub fn is_loaded(&self) -> bool {
        matches!(*self.inner.load.borrow(), Load::Ready(_))
    }

    /// Starts loading the model on a thread of its own, once (later calls do nothing).
    pub fn start_loading(&self) {
        if self.inner.started.swap(true, Ordering::SeqCst) {
            return;
        }
        self.inner.load.send_replace(Load::Loading);
        let inner = self.inner.clone();
        let spawned = std::thread::Builder::new()
            .name("ko-stt-load".into())
            .spawn(move || {
                install_log_hooks();
                let started = Instant::now();
                let mut params = WhisperContextParameters::default();
                params.use_gpu(false);
                match WhisperContext::new_with_params(&inner.path, params) {
                    Ok(ctx) => {
                        let ms = started.elapsed().as_millis();
                        // The same shape as the server's start marks, after the start is over.
                        tracing::info!(
                            step = "speech model loaded",
                            ms,
                            model = %inner.model,
                            threads = inner.threads,
                            "start step"
                        );
                        inner.load.send_replace(Load::Ready(Arc::new(ctx)));
                    }
                    Err(e) => {
                        tracing::error!(error = %e, model = %inner.model, "the speech model could not be loaded");
                        inner
                            .load
                            .send_replace(Load::Failed(format!("the speech model could not be loaded: {e}")));
                    }
                }
            });
        if let Err(e) = spawned {
            self.inner
                .load
                .send_replace(Load::Failed(format!("cannot start the model loader: {e}")));
        }
    }

    /// Loads the model once `ready()` says so (polled every `poll` on a thread of its own), or
    /// after `max_wait` whatever it says, or when a transcription asks first.
    pub fn load_when(
        &self,
        ready: impl Fn() -> bool + Send + 'static,
        poll: Duration,
        max_wait: Duration,
    ) {
        let this = self.clone();
        let spawned = std::thread::Builder::new()
            .name("ko-stt-wait".into())
            .spawn(move || {
                let since = Instant::now();
                while !this.inner.started.load(Ordering::SeqCst)
                    && !ready()
                    && since.elapsed() < max_wait
                {
                    std::thread::sleep(poll);
                }
                this.start_loading();
            });
        if spawned.is_err() {
            self.start_loading();
        }
    }

    /// The loaded model, waiting for the load (started now if it was not) at most the load wait.
    pub async fn ready(&self) -> Result<Arc<WhisperContext>, ModelError> {
        let mut rx = self.inner.load.subscribe();
        self.start_loading();
        let waited = tokio::time::timeout(
            self.inner.load_wait,
            rx.wait_for(|l| matches!(l, Load::Ready(_) | Load::Failed(_))),
        )
        .await;
        let state = match waited {
            Ok(Ok(state)) => state.clone(),
            Ok(Err(_)) => return Err(ModelError::Http("the speech model loader stopped".into())),
            Err(_) => {
                return Err(ModelError::Status {
                    status: 503,
                    body: "the speech model is still loading".into(),
                });
            }
        };
        match state {
            Load::Ready(ctx) => Ok(ctx),
            Load::Failed(why) => Err(ModelError::Http(why)),
            Load::NotStarted | Load::Loading => Err(ModelError::Status {
                status: 503,
                body: "the speech model is still loading".into(),
            }),
        }
    }

    /// Transcribes 16 kHz mono samples (the work behind [`SpeechToText::transcribe`]).
    ///
    /// The sound is read in windows ([`LocalStt::with_window`]), each a whisper.cpp run of its
    /// own through the gate: live speech takes the gate first and waits at most the queue wait
    /// (503 past it); a job's call ([`Priority::Background`]) waits as long as it takes and gives
    /// the gate up between windows. The whole call has a time limit by its length, counted from
    /// its first window (504 past it).
    pub async fn transcribe_pcm(
        &self,
        pcm: Vec<f32>,
        language_hint: Option<&str>,
    ) -> Result<Transcript, ModelError> {
        if pcm.is_empty() {
            return Ok(Transcript {
                text: String::new(),
                language: language_hint.unwrap_or("und").to_owned(),
                segments: Vec::new(),
            });
        }
        let ctx = self.ready().await?;
        let priority = Priority::of_current_task();
        let allowed = self.inner.time_limit.for_samples(pcm.len());
        let threads = self.inner.threads;
        let mut hint = language_hint
            .map(str::trim)
            .filter(|l| !l.is_empty() && l.len() <= 8)
            .map(str::to_ascii_lowercase);
        let pcm = Arc::new(pcm);
        let mut deadline: Option<Instant> = None;
        let mut segments = Vec::new();
        let mut language = None;
        for range in limits::windows(pcm.len(), self.inner.window) {
            let pass = match priority {
                Priority::Live => {
                    tokio::time::timeout(self.inner.queue_wait, self.inner.gate.acquire(priority))
                        .await
                        .map_err(|_| ModelError::Status {
                            status: 503,
                            body: "speech-to-text is busy".into(),
                        })?
                }
                Priority::Background => self.inner.gate.acquire(priority).await,
            };
            let deadline = *deadline.get_or_insert_with(|| Instant::now() + allowed);
            let left = deadline.saturating_duration_since(Instant::now());
            let too_slow = || ModelError::Status {
                status: 504,
                body: format!(
                    "transcribing took longer than {} seconds",
                    allowed.as_secs()
                ),
            };
            if left.is_zero() {
                return Err(too_slow());
            }
            let offset_ms = limits::duration_of(range.start).as_millis();
            let offset_ms = u64::try_from(offset_ms).unwrap_or(u64::MAX);
            let ctx = ctx.clone();
            let pcm = pcm.clone();
            let window_hint = hint.clone();
            // The pass goes with the run: if the time limit ends the wait, whisper.cpp still
            // finishes this window on its thread, and the gate stays taken until it has.
            let task = tokio::task::spawn_blocking(move || {
                let mut window = pcm.get(range).map(<[f32]>::to_vec).unwrap_or_default();
                if window.len() < MIN_SAMPLES {
                    window.resize(MIN_SAMPLES, 0.0);
                }
                let result = run(&ctx, &window, threads, window_hint.as_deref());
                drop(pass);
                result
            });
            let part = tokio::time::timeout(left, task)
                .await
                .map_err(|_| too_slow())?
                .map_err(|e| ModelError::Http(format!("speech-to-text task failed: {e}")))??;
            if language.is_none() && part.language != "und" {
                // Later windows keep the language the first one heard.
                hint = Some(part.language.clone());
                language = Some(part.language);
            }
            segments.extend(part.segments.into_iter().map(|s| TranscriptSegment {
                start_ms: s.start_ms.saturating_add(offset_ms),
                end_ms: s.end_ms.saturating_add(offset_ms),
                text: s.text,
            }));
        }
        let text = segments
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        Ok(Transcript {
            text,
            language: language.unwrap_or_else(|| "und".to_owned()),
            segments,
        })
    }
}

/// One whisper.cpp run over `pcm`.
fn run(
    ctx: &WhisperContext,
    pcm: &[f32],
    threads: usize,
    hint: Option<&str>,
) -> Result<Transcript, ModelError> {
    let failed = |e: whisper_rs::WhisperError| ModelError::Http(format!("whisper.cpp: {e}"));
    let mut state = ctx.create_state().map_err(failed)?;
    let multilingual = ctx.is_multilingual();
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_n_threads(i32::try_from(threads).unwrap_or(1));
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    params.set_no_context(true);
    params.set_suppress_blank(true);
    let language = match (multilingual, hint) {
        (false, _) => "en",
        (true, Some(h)) if whisper_rs::get_lang_id(h).is_some() => h,
        (true, _) => "auto",
    };
    params.set_language(Some(language));
    state.full(params, pcm).map_err(failed)?;
    let mut segments = Vec::new();
    for segment in state.as_iter() {
        let text = segment.to_str_lossy().map_err(failed)?.trim().to_owned();
        if is_non_speech(&text) {
            continue;
        }
        // whisper.cpp's timestamps are in centiseconds.
        let start_ms = u64::try_from(segment.start_timestamp()).unwrap_or(0) * 10;
        let end_ms = u64::try_from(segment.end_timestamp()).unwrap_or(0) * 10;
        segments.push(TranscriptSegment {
            start_ms,
            end_ms: end_ms.max(start_ms),
            text,
        });
    }
    let text = segments
        .iter()
        .map(|s| s.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let language = if multilingual {
        whisper_rs::get_lang_str(state.full_lang_id_from_state())
            .unwrap_or("und")
            .to_owned()
    } else {
        "en".to_owned()
    };
    Ok(Transcript {
        text,
        language,
        segments,
    })
}

#[async_trait]
impl SpeechToText for LocalStt {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "whisper.cpp".into(),
            model: self.inner.model.clone(),
            // Runs in this process: no audio leaves the server.
            self_hosted: true,
            covered_by_agreement: false,
        }
    }

    async fn transcribe(
        &self,
        audio: &[u8],
        mime: &str,
        language_hint: Option<&str>,
    ) -> Result<Transcript, ModelError> {
        let pcm = audio::to_pcm16k_capped(
            audio,
            mime,
            self.inner.ffmpeg.as_deref(),
            self.inner.decode_timeout,
            self.inner.max_audio,
        )
        .await
        .map_err(audio_error)?;
        self.transcribe_pcm(pcm, language_hint).await
    }
}
