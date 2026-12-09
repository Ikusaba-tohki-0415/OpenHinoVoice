//! WAV を speech.cpp で認識させ、原文を本家の `local`（OpenAI 互換）の接続先に向けた整形へ通す。
//! 整形の接続先は、ここで 127.0.0.1 に立てる偽のサーバー。`make test` が WAV を作って流す。
//! tests/ に置かないのは、tests/ のテストが openhinovoice の実行ファイルを必要とし、それがまだ macOS でビルドできないため。
//!   cargo run --example mac_pipeline -- <WAV>

#[cfg(target_os = "macos")]
#[path = "mac_probe_support/format_stub.rs"]
mod format_stub;

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    pipeline::run();
}

#[cfg(target_os = "macos")]
mod pipeline {
    use super::format_stub::FormatStub;
    use openhinovoice::{asr, config, format};
    use std::path::Path;
    use std::time::{Duration, Instant};

    const RUNS: usize = 10;
    const MAX_CER: f64 = 0.05;
    const MAX_MEDIAN: Duration = Duration::from_millis(500);
    const FORMATTED: &str = "今日は雨だったので、駅まで歩かずにバスで会社へ向かいました。";

    fn fail(message: impl std::fmt::Display) -> ! {
        eprintln!("FAIL: {message}");
        std::process::exit(1);
    }

    pub fn run() {
        let Some(wav_path) = std::env::args().nth(1) else {
            fail("認識させる WAV を引数に渡してください。make test で流せます");
        };
        let bytes = std::fs::read(&wav_path).unwrap_or_else(|e| {
            fail(format!(
                "{wav_path} を読めません（{e}）。scripts/mac/make-fixture-wav.sh で作ってください"
            ))
        });
        let wav = asr::parse_wav(&bytes).unwrap_or_else(|e| fail(e));
        let expected = std::fs::read_to_string(Path::new(&wav_path).with_extension("txt"))
            .unwrap_or_else(|e| fail(format!("WAV の隣に、読ませた文の .txt がありません（{e}）")));

        // HOME を空のフォルダに向ける前に、利用者の HOME から speech.cpp とモデルの場所を取る
        let speech = config::find_speech_exe();
        if !Path::new(&speech).is_file() {
            fail(format!(
                "speech.cpp がありません（{speech}）。docs/mac-port.md の 3 章の手順で入れてください"
            ));
        }
        let model_name = config::parse("").unwrap().model;
        let model = fetched_model_file(&speech, &model_name);

        let stub = FormatStub::start(FORMATTED);
        let home =
            std::env::temp_dir().join(format!("openhinovoice-mac-pipeline-{}", std::process::id()));
        std::env::set_var("HOME", &home);
        let config_path = config::config_path();
        std::fs::create_dir_all(config_path.parent().unwrap()).unwrap();
        std::fs::write(
            &config_path,
            format!(
                "speech_exe = {}\nmodel = {}\n\n[format]\nprovider = \"local\"\nbase_url = {}\nmodel = \"format-stub\"\n",
                toml::Value::from(speech.as_str()),
                toml::Value::from(model.as_str()),
                toml::Value::from(stub.base_url.as_str()),
            ),
        )
        .unwrap();
        let cfg = config::load().unwrap_or_else(|e| fail(e));

        let mut worker = asr::Worker::spawn(&cfg.speech_exe, &cfg.model)
            .unwrap_or_else(|e| fail(format!("worker を起動できません: {e}")));
        worker
            .wait_ready(Duration::from_secs(120))
            .unwrap_or_else(|e| fail(format!("worker が準備を終えません: {e}")));
        let mut times = Vec::new();
        let mut worst_cer = 0.0f64;
        let mut raw = String::new();
        for run in 0..RUNS {
            let started = Instant::now();
            raw = recognize(&mut worker, &format!("r{run}"), &wav);
            times.push(started.elapsed());
            worst_cer = worst_cer.max(cer(&expected, &raw));
        }
        worker.shutdown();
        times.sort();
        let median = (times[RUNS / 2 - 1] + times[RUNS / 2]) / 2;

        let started = Instant::now();
        let formatted = format::format_long(&cfg.format, &raw, &|| false, |_| {}, &|_| {})
            .unwrap_or_else(|e| fail(format!("整形が通りません: {e}")));
        let round_trip = started.elapsed();
        let requests = stub.take_requests();
        let _ = std::fs::remove_dir_all(&home);

        let seconds = wav.pcm_le.len() as f64 / 2.0 / f64::from(wav.sample_rate);
        println!("原文: {raw}");
        println!("整形: {}", formatted.text);
        println!("認識の CER: {worst_cer:.3}（{RUNS} 回のうち最大）");
        println!(
            "認識の時間: 中央値 {:.3} 秒（{RUNS} 回、最小 {:.3}、最大 {:.3}、音声 {seconds:.1} 秒）",
            median.as_secs_f64(),
            times[0].as_secs_f64(),
            times[RUNS - 1].as_secs_f64(),
        );
        println!(
            "整形の往復: {:.1} ミリ秒（偽のサーバー）",
            round_trip.as_secs_f64() * 1000.0
        );

        if requests.len() != 1 || requests[0].path != "/v1/chat/completions" {
            let paths: Vec<&str> = requests.iter().map(|r| r.path.as_str()).collect();
            fail(format!(
                "整形の依頼が /v1/chat/completions に 1 回だけ届いていない: {paths:?}"
            ));
        }
        let body: serde_json::Value = serde_json::from_str(&requests[0].body).unwrap();
        let has_raw = body["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|m| m["role"] == "user" && m["content"] == raw.as_str());
        if body["model"] != "format-stub" || !has_raw {
            fail(format!(
                "整形の依頼に、設定のモデルか原文が入っていない: {body}"
            ));
        }
        if formatted.text != FORMATTED {
            fail("偽のサーバーが返した文が、整形の結果になっていない");
        }
        if worst_cer > MAX_CER {
            fail(format!("CER {worst_cer:.3} が {MAX_CER} を超えた"));
        }
        if median > MAX_MEDIAN {
            fail(format!(
                "認識の中央値 {:.3} 秒が {:.1} 秒を超えた",
                median.as_secs_f64(),
                MAX_MEDIAN.as_secs_f64()
            ));
        }
        println!("PASS");
    }

    /// `speech models --json` から、取ってあるモデルのファイルの場所を返す。HOME を変えても同じモデルを読ませるため
    fn fetched_model_file(speech: &str, model: &str) -> String {
        let output = std::process::Command::new(speech)
            .args(["models", "--json"])
            .output()
            .unwrap_or_else(|e| fail(format!("speech models を実行できません: {e}")));
        let catalog: serde_json::Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|e| fail(format!("speech models --json を読めません: {e}")));
        let (name, kind) = model.split_once(':').unwrap_or((model, ""));
        catalog["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["name"] == name)
            .flat_map(|m| m["files"].as_array().into_iter().flatten())
            .find(|f| f["type"] == kind && f["fetched"] == true)
            .and_then(|f| f["path"].as_str())
            .map(str::to_string)
            .unwrap_or_else(|| {
                fail(format!(
                    "認識モデル {model} がありません。`{speech} pull {model}` で取ってください"
                ))
            })
    }

    /// 起動済みの worker に WAV を 0.1 秒ずつ送り、原文が返るまで待つ
    fn recognize(worker: &mut asr::Worker, id: &str, wav: &asr::WavData) -> String {
        let chunk_bytes = (wav.sample_rate as usize / 10) * 2;
        let progress = |worker: &mut asr::Worker| {
            worker
                .poll_writer()
                .unwrap_or_else(|e| fail(format!("worker へ送れません: {e}")));
            std::thread::sleep(Duration::from_millis(1));
        };
        for chunk in wav.pcm_le.chunks(chunk_bytes) {
            while !worker.send_chunk(id, chunk).unwrap_or_else(|e| fail(e)) {
                progress(worker);
            }
        }
        while !worker
            .transcribe(id, wav.sample_rate, "")
            .unwrap_or_else(|e| fail(e))
        {
            progress(worker);
        }
        worker
            .wait_end(id, Duration::from_secs(60))
            .unwrap_or_else(|e| fail(format!("認識が終わりません: {e}")))
    }

    /// 句読点と空白を除いた文字単位の誤り率（編集距離 ÷ 正解の文字数）
    fn cer(expected: &str, actual: &str) -> f64 {
        let normalize =
            |s: &str| -> Vec<char> { s.chars().filter(|c| c.is_alphanumeric()).collect() };
        let (want, got) = (normalize(expected), normalize(actual));
        let mut row: Vec<usize> = (0..=got.len()).collect();
        for (i, w) in want.iter().enumerate() {
            let mut diagonal = row[0];
            row[0] = i + 1;
            for (j, g) in got.iter().enumerate() {
                let next = (diagonal + usize::from(w != g))
                    .min(row[j] + 1)
                    .min(row[j + 1] + 1);
                diagonal = row[j + 1];
                row[j + 1] = next;
            }
        }
        row[got.len()] as f64 / want.len() as f64
    }
}
