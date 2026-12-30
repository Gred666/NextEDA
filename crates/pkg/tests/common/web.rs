//! A website a market can be on.

use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

/// Files by path; each answers with its length and first bytes' hash as `ETag`.
pub type Files = Arc<Mutex<BTreeMap<String, Vec<u8>>>>;

/// The paths asked for, and whether the answer was "not modified".
pub type Asked = Arc<Mutex<Vec<(String, bool)>>>;

/// A website anyone could rent: it serves files and signs nothing.
pub struct Website {
    pub base: String,
    pub files: Files,
    pub asked: Asked,
}

impl Website {
    pub fn open() -> Website {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (files, asked) = (Files::default(), Asked::default());
        let (served, seen) = (files.clone(), asked.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let request = lines.next().unwrap().unwrap();
                let path = request.split(' ').nth(1).unwrap().to_owned();
                let known = lines
                    .map_while(|l| l.ok().filter(|l| !l.is_empty()))
                    .filter_map(|l| {
                        l.split_once(": ")
                            .map(|(k, v)| (k.to_owned(), v.to_owned()))
                    })
                    .find(|(k, _)| k.eq_ignore_ascii_case("if-none-match"))
                    .map(|(_, tag)| tag);
                let body = served.lock().unwrap().get(&path).cloned();
                let tag = body
                    .as_ref()
                    .map(|b| format!("\"{}\"", nexteda_plugin_sdk::hex_sha256(b)));
                let same = tag.is_some() && known == tag;
                let status = match (&body, same) {
                    (_, true) => "304 Not Modified",
                    (Some(_), _) => "200 OK",
                    (None, _) => "404 Not Found",
                };
                seen.lock().unwrap().push((path, same));
                let body = body.filter(|_| !same).unwrap_or_default();
                let tag = tag.unwrap_or("\"\"".to_owned());
                let head = format!(
                    "HTTP/1.1 {status}\r\nConnection: close\r\nETag: {tag}\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        Website { base, files, asked }
    }

    pub fn put(&self, path: &str, body: impl Into<Vec<u8>>) {
        self.files
            .lock()
            .unwrap()
            .insert(path.to_owned(), body.into());
    }

    pub fn index(&self) -> Value {
        serde_json::from_slice(&self.files.lock().unwrap()["/marketplace.json"]).unwrap()
    }

    pub fn address(&self) -> String {
        format!("{}/marketplace.json", self.base)
    }
}
