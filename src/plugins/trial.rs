//! Per-test services. A replay never falls through to the network.
use super::host::{QUOTA, Reply, Request};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::File,
    io::{BufRead, BufReader, BufWriter, Read, Write},
    path::Path,
};

#[derive(Serialize, Deserialize)]
struct Exchange {
    request: String,
    response: Reply,
}

#[derive(Default)]
pub struct Trial {
    values: HashMap<String, String>,
    pub logs: Vec<String>,
    pub failure: Option<String>,
    record: Option<BufWriter<File>>,
    replay: Option<BufReader<File>>,
}

impl Trial {
    pub fn save(&mut self, path: &Path) -> std::io::Result<()> {
        self.record = Some(BufWriter::new(File::create_new(path)?));
        Ok(())
    }

    pub fn offline(&mut self, path: &Path) -> std::io::Result<()> {
        self.replay = Some(BufReader::new(File::open(path)?));
        Ok(())
    }

    pub(super) fn local(&mut self, request: Request) -> Reply {
        match request {
            Request::Read(key) => return Ok((String::new(), self.values.get(&key).cloned())),
            Request::Write(key, Some(value)) => {
                let used: usize = self
                    .values
                    .iter()
                    .filter(|(k, _)| **k != key)
                    .map(|(k, v)| k.len() + v.len())
                    .sum();
                if used + key.len() + value.len() > QUOTA {
                    return Err("plugin storage size limit exceeded".into());
                }
                self.values.insert(key, value);
            }
            Request::Write(key, None) => {
                self.values.remove(&key);
            }
            Request::Log(message) => self.logs.push(message),
            Request::Get { .. } => unreachable!(),
        }
        Ok((String::new(), None))
    }

    pub(super) fn record(&mut self, request: String, response: Reply) -> Reply {
        if let Some(file) = &mut self.record {
            let exchange = Exchange { request, response };
            if let Err(e) = serde_json::to_writer(&mut *file, &exchange)
                .map_err(std::io::Error::other)
                .and_then(|_| file.write_all(b"\n"))
                .and_then(|_| file.flush())
            {
                let message = format!("cannot save response: {e}");
                self.failure = Some(message.clone());
                return Err(message);
            }
            return exchange.response;
        }
        response
    }

    pub(super) fn replay(&mut self, request: &str, hosts: &[String]) -> Option<Reply> {
        let reader = self.replay.as_mut()?;
        let mut read = || -> Result<Exchange, String> {
            let mut line = String::new();
            // Allow for JSON escaping of an 8 MiB response.
            reader
                .take(64 * 1024 * 1024)
                .read_line(&mut line)
                .map_err(|e| e.to_string())?;
            if line.is_empty() {
                return Err(format!(
                    "no saved response for {request}; record again with --save"
                ));
            }
            let exchange: Exchange = serde_json::from_str(&line)
                .map_err(|e| format!("invalid response for {request}: {e}"))?;
            if exchange.request != request {
                return Err(format!(
                    "expected saved request {}, got {request}; record again with --save",
                    exchange.request
                ));
            }
            if let Ok((url, _)) = &exchange.response {
                for target in [request, url] {
                    let url = reqwest::Url::parse(target).map_err(|e| e.to_string())?;
                    let host = url.host_str().unwrap_or_default();
                    if !hosts.iter().any(|h| h == host) {
                        return Err(format!("undeclared host: {host}"));
                    }
                }
            }
            Ok(exchange)
        };
        Some(match read() {
            Ok(exchange) => exchange.response,
            Err(message) => {
                self.failure = Some(message.clone());
                Err(message)
            }
        })
    }
}
