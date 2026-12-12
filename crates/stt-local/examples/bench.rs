//! Measures the numbers spec 0213 reports: model load time, resident memory with the model loaded,
//! and the real-time factor of a transcription. Not a test.
//!
//!     cargo run --release -p ko-stt-local --features whisper --example bench -- <model> <wav> [threads]
//!
//! Run under `taskset -c 0,1` with `2` to approximate a Machine with two CPUs.

use std::time::Instant;

use ko_models::SpeechToText;
use ko_stt_local::LocalStt;
use ko_stt_local::audio::{SAMPLE_RATE, wav_to_pcm16k};

fn status(field: &str) -> String {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with(field))
                .map(|l| l[field.len()..].trim().to_owned())
        })
        .unwrap_or_else(|| "?".into())
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let model = args.next().ok_or("usage: bench <model> <wav> [threads]")?;
    let wav = args.next().ok_or("usage: bench <model> <wav> [threads]")?;
    let mut stt = LocalStt::new(&model);
    if let Some(t) = args.next() {
        stt = stt.with_threads(t.parse()?);
    }
    println!("rss before load: {}", status("VmRSS:"));
    let t0 = Instant::now();
    stt.ready().await?;
    println!("load: {} ms", t0.elapsed().as_millis());
    println!("rss after load: {}", status("VmRSS:"));
    let bytes = std::fs::read(&wav)?;
    let seconds = wav_to_pcm16k(&bytes)?.len() as f64 / f64::from(SAMPLE_RATE);
    for run in 1..=2 {
        let t = Instant::now();
        let out = stt.transcribe(&bytes, "audio/wav", None).await?;
        let took = t.elapsed().as_secs_f64();
        println!(
            "run {run}: {seconds:.1} s of audio in {took:.2} s with {} threads, real-time factor {:.3}; {} segments",
            stt.threads(),
            took / seconds,
            out.segments.len()
        );
        if run == 1 {
            println!("text: {}", out.text);
        }
    }
    println!("rss peak (VmHWM): {}", status("VmHWM:"));
    Ok(())
}
