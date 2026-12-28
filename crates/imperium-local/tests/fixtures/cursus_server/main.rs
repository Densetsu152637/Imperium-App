//! Standalone CPU test executable. It recognizes only the fixture input and serves loopback HTTP.

mod contract;
mod sentinel;

use std::collections::HashMap;
use std::error::Error;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
use std::time::Duration;

use contract::{CHAT_REQUEST, MODEL_CONTENTS, MODEL_FILE, VERSION};

const CHAT_REPLY: &str = r#"{"id":"fixture","object":"chat.completion","created":0,"model":"fixture","choices":[{"index":0,"message":{"role":"assistant","content":"Pong"},"finish_reason":"stop"}]}"#;
const IO_TIMEOUT: Duration = Duration::from_secs(2);

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args == ["--version"] {
        println!("{VERSION}");
        return Ok(());
    }
    if args == ["--sentinel-control"] {
        println!("{}", sentinel::detected_library()?);
        return Ok(());
    }

    let port = fixture_port(&args)?;
    let loaded_library = sentinel::detected_library()?;
    let health = format!(
        "{}\n{}\n{loaded_library}",
        std::env::current_exe()?.display(),
        std::env::current_dir()?.display(),
    );
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    for connection in listener.incoming() {
        if let Err(error) = respond(connection?, &health) {
            eprintln!("fixture request failed: {error}");
        }
    }
    Ok(())
}

fn fixture_port(args: &[String]) -> Result<u16, Box<dyn Error>> {
    let pairs = args.chunks_exact(2);
    let parsed: HashMap<_, _> = pairs
        .clone()
        .map(|pair| (pair[0].as_str(), pair[1].as_str()))
        .collect();
    if !pairs.remainder().is_empty() || parsed.len() != 8 || args.len() != 16 {
        return Err("unexpected fixture arguments".into());
    }
    for (key, expected) in [
        ("--host", "127.0.0.1"),
        ("--device", "cpu"),
        ("--alias", "fixture"),
        ("--parallel", "1"),
        ("--ctx-size", "32"),
    ] {
        if parsed.get(key) != Some(&expected) {
            return Err(format!("incorrect fixture argument {key}").into());
        }
    }
    let model = Path::new(parsed.get("--model").ok_or("missing fixture model")?);
    let tokenizer = Path::new(
        parsed
            .get("--tokenizer")
            .ok_or("missing fixture tokenizer")?,
    );
    if model.file_name().and_then(|name| name.to_str()) != Some(MODEL_FILE)
        || tokenizer != model.with_file_name("tokenizer.json")
        || std::fs::read(model)? != MODEL_CONTENTS
    {
        return Err("expected synthetic fixture input".into());
    }
    let port = parsed
        .get("--port")
        .ok_or("missing fixture port")?
        .parse()?;
    if port == 0 {
        return Err("expected the assigned loopback port".into());
    }
    Ok(port)
}

fn respond(mut stream: TcpStream, health: &str) -> Result<(), Box<dyn Error>> {
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    let mut input = BufReader::new((&mut stream).take(8192));
    let mut first = String::new();
    let mut length = None;
    input.read_line(&mut first)?;
    loop {
        let mut header = String::new();
        if input.read_line(&mut header)? == 0 || header == "\r\n" {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("Content-Length")
        {
            length = Some(value.trim().parse::<usize>()?);
        }
    }
    let mut body = [0; CHAT_REQUEST.len()];
    let (status, media_type, text) = match first.trim_end() {
        "GET /health HTTP/1.1" => ("200 OK", "text/plain", health),
        "POST /v1/chat/completions HTTP/1.1" if length == Some(body.len()) => {
            input.read_exact(&mut body)?;
            if body.as_slice() == CHAT_REQUEST.as_bytes() {
                ("200 OK", "application/json", CHAT_REPLY)
            } else {
                (
                    "400 Bad Request",
                    "text/plain",
                    "unexpected fixture request",
                )
            }
        }
        _ => (
            "400 Bad Request",
            "text/plain",
            "unexpected fixture request",
        ),
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {media_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len(),
    )?;
    Ok(())
}
