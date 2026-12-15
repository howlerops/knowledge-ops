//! Times the parts of a transcription separately: the log-mel of the audio, the encoder over one
//! 30-second window, and one decoder step. Works with any model of the right shapes, so it can be
//! run on a model with random weights where the real one cannot be downloaded (spec 0213's
//! measurements); a transcription's time is then about
//! `mel + windows × encode + tokens × step`. Not a test.
//!
//!     cargo run --release -p ko-stt-local --features whisper --example bench_parts -- <model> <seconds> [threads]
//!
//! Run under `taskset -c 0,1` with `2` to approximate a Machine with two CPUs.

use std::time::Instant;

use whisper_rs::{WhisperContext, WhisperContextParameters};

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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let usage = "usage: bench_parts <model> <seconds> [threads]";
    let mut args = std::env::args().skip(1);
    let model = args.next().ok_or(usage)?;
    let seconds: usize = args.next().ok_or(usage)?.parse()?;
    let threads: usize = match args.next() {
        Some(t) => t.parse()?,
        None => std::thread::available_parallelism().map_or(1, |n| n.get()),
    };
    whisper_rs::install_logging_hooks();
    println!("rss before load: {}", status("VmRSS:"));
    let t = Instant::now();
    let mut params = WhisperContextParameters::default();
    params.use_gpu(false);
    let ctx = WhisperContext::new_with_params(&model, params)?;
    println!("load: {} ms", t.elapsed().as_millis());
    let mut state = ctx.create_state()?;
    println!("rss after load and state: {}", status("VmRSS:"));

    // A tone with some noise: the mel's cost does not depend on what is said.
    let n = seconds * 16_000;
    let pcm: Vec<f32> = (0..n)
        .map(|i| {
            let x = i as f32 / 16_000.0;
            0.1 * (x * 440.0 * std::f32::consts::TAU).sin()
                + 0.01 * ((i * 7919 % 101) as f32 / 101.0)
        })
        .collect();
    let t = Instant::now();
    state.pcm_to_mel(&pcm, threads)?;
    let mel = t.elapsed().as_secs_f64();
    println!("mel of {seconds} s: {:.0} ms", mel * 1000.0);

    let mut encode = Vec::new();
    for _ in 0..3 {
        let t = Instant::now();
        state.encode(0, threads)?;
        encode.push(t.elapsed().as_secs_f64());
    }
    println!(
        "encode one 30 s window, {threads} threads: {:?} ms",
        encode
            .iter()
            .map(|s| (s * 1000.0).round())
            .collect::<Vec<_>>()
    );

    // The prompt (start of transcript, no timestamps), then one token at a time.
    let prompt = [ctx.token_sot(), ctx.token_not()];
    state.decode(&prompt, 0, threads)?;
    let steps: u32 = 48;
    let t = Instant::now();
    for i in 0..steps as usize {
        state.decode(&[ctx.token_beg() - 1 - i as i32], prompt.len() + i, threads)?;
    }
    let step = t.elapsed().as_secs_f64() / f64::from(steps);
    println!("decoder step, {threads} threads: {:.1} ms", step * 1000.0);
    let best_encode = encode.iter().copied().fold(f64::INFINITY, f64::min);
    // About 2.7 tokens a second of speech (jfk.wav: 11 s, 27 tokens).
    for clip in [11.0_f64, 60.0] {
        let windows = (clip / 30.0).ceil();
        let tokens = (clip * 2.7).round();
        let total = mel * clip / seconds as f64 + windows * best_encode + tokens * step;
        println!(
            "estimate for {clip:.0} s of speech: {total:.2} s, real-time factor {:.3} ({windows} windows, {tokens} tokens)",
            total / clip
        );
    }
    println!("rss peak (VmHWM): {}", status("VmHWM:"));
    Ok(())
}
