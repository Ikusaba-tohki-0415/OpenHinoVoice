//! 常駐アイコンのメニューを、常駐アプリとは別のプロセスからアクセシビリティ API で操作する。mac_core_probe が使う。
//! 自分のプロセスのメニューを AXPress すると、AppKit のメニューの処理が呼んだスレッドでそのまま走り、
//! メインスレッドの外で落ちる。そのため、確かめる側のプロセスの中からは押さない。
//!   mac_status_menu <pid> open | titles | choose <項目の題>
//! titles は項目の題を 1 行に 1 つ出す。失敗したら理由を標準エラーに出し、終了コード 1 で終わる

#[cfg(target_os = "macos")]
#[path = "mac_probe_support/ax.rs"]
#[allow(dead_code)]
mod ax;
#[cfg(target_os = "macos")]
#[path = "mac_probe_support/status_menu.rs"]
mod status_menu;

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [pid, command, ref rest @ ..] => match (pid.parse::<u32>(), command, rest) {
            (Ok(pid), "open", []) => status_menu::open(pid),
            (Ok(pid), "titles", []) => status_menu::titles(pid).map(|titles| {
                for title in titles {
                    println!("{title}");
                }
            }),
            (Ok(pid), "choose", [name]) => status_menu::choose(pid, name),
            _ => Err(format!("引数が違います: {args:?}")),
        },
        _ => Err(format!("引数が違います: {args:?}")),
    };
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
