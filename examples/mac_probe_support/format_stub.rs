//! 整形の接続先の代わりに 127.0.0.1 の空きポートに立てる、OpenAI 互換の偽のサーバー。
//! 届いた依頼を記録し、どの依頼にも決まった文を SSE で返す。

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

pub struct Request {
    pub path: String,
    pub body: String,
}

pub struct FormatStub {
    pub base_url: String,
    requests: Arc<Mutex<Vec<Request>>>,
}

impl FormatStub {
    pub fn start(reply: &str) -> FormatStub {
        let listener = TcpListener::bind("127.0.0.1:0").expect("空きポートで待ち受けられること");
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&requests);
        let reply = reply.to_string();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = answer(stream, &reply, &record);
            }
        });
        FormatStub { base_url, requests }
    }

    pub fn take_requests(&self) -> Vec<Request> {
        std::mem::take(&mut self.requests.lock().unwrap())
    }
}

fn answer(mut stream: TcpStream, reply: &str, record: &Mutex<Vec<Request>>) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
    let mut length = 0;
    loop {
        line.clear();
        reader.read_line(&mut line)?;
        if line.trim_end().is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    // 応答を返す前に記録する。返した後だと、整形を終えた呼び出し側が記録より先に見ることがある
    record.lock().unwrap().push(Request {
        path,
        body: String::from_utf8_lossy(&body).into_owned(),
    });

    let delta = serde_json::json!({ "choices": [{ "index": 0, "delta": { "content": reply } }] });
    let stop =
        serde_json::json!({ "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }] });
    let events = format!("data: {delta}\n\ndata: {stop}\n\ndata: [DONE]\n\n");
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{events}",
        events.len()
    )
}
