//! Per-test services. A replay never falls through to the network.
use super::host::{QUOTA, Reply, Request};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::File,
    io::{BufRead, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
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
    pub failure: Option<(usize, String)>,
    record: Option<(PathBuf, BufWriter<File>)>,
    replay: Option<Replay>,
}

impl Trial {
    pub fn save(&mut self, path: &Path) -> std::io::Result<()> {
        let mut options = File::options();
        options.write(true).create_new(true);
        // Addresses and pages can contain secrets.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        self.record = Some((path.into(), BufWriter::new(options.open(path)?)));
        Ok(())
    }

    pub fn offline(&mut self, path: &Path) -> std::io::Result<()> {
        self.replay = Some(Replay {
            path: path.into(),
            reader: BufReader::new(File::open(path)?),
            line: 0,
        });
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

    pub(super) fn record(&mut self, request: String, response: Reply, line: usize) -> Reply {
        if let Some((path, file)) = &mut self.record {
            let exchange = Exchange { request, response };
            if let Err(e) = serde_json::to_writer(&mut *file, &exchange)
                .map_err(std::io::Error::other)
                .and_then(|_| file.write_all(b"\n"))
                .and_then(|_| file.flush())
            {
                let message = format!("cannot save response to {}: {e}", path.display());
                self.failure.get_or_insert((line, message.clone()));
                return Err(message);
            }
            return exchange.response;
        }
        response
    }

    pub(super) fn replay(&mut self, request: &str, hosts: &[String], line: usize) -> Option<Reply> {
        let replay = self.replay.as_mut()?;
        Some(match replay.next(request, hosts) {
            Ok(exchange) => exchange.response,
            Err(error) => {
                let message = replay.diagnostic(&error);
                self.failure.get_or_insert((line, message.clone()));
                Err(message)
            }
        })
    }

    pub fn finish(&mut self) -> Result<(), String> {
        if let Some(replay) = &mut self.replay {
            replay.line += 1;
            match replay.reader.fill_buf() {
                Ok([]) => (),
                Ok(_) => {
                    return Err(replay.diagnostic(
                        "unused response. Check the plugin's requests or record again with --save",
                    ));
                }
                Err(e) => return Err(replay.diagnostic(&e.to_string())),
            }
        }
        Ok(())
    }
}

struct Replay {
    path: PathBuf,
    reader: BufReader<File>,
    line: usize,
}

impl Replay {
    fn diagnostic(&self, error: &str) -> String {
        format!("{}:{}: {error}", self.path.display(), self.line)
    }

    fn next(&mut self, request: &str, hosts: &[String]) -> Result<Exchange, String> {
        self.line += 1;
        let mut line = String::new();
        // Allow for JSON escaping of an 8 MiB response.
        (&mut self.reader)
            .take(64 * 1024 * 1024)
            .read_line(&mut line)
            .map_err(|e| e.to_string())?;
        if line.is_empty() {
            return Err(format!(
                "no saved response for {request}. Record again with --save"
            ));
        }
        if line.trim().is_empty() {
            return Err("blank record. Remove the blank line or record again with --save".into());
        }
        let exchange: Exchange = serde_json::from_str(&line).map_err(|e| {
            // The decoder sees just one line. Report the physical JSONL position instead.
            let message = e.to_string();
            let reason = message
                .strip_suffix(&format!(" at line {} column {}", e.line(), e.column()))
                .unwrap_or(&message);
            format!(
                "invalid response for {request} at column {}: {reason}",
                e.column()
            )
        })?;
        if exchange.request.len() > super::host::URL_LIMIT {
            return Err("recorded request URL too long".into());
        }
        if exchange.request != request {
            return Err(format!(
                "expected saved request {}, got {request}. Record again with --save",
                exchange.request
            ));
        }
        // Reply also represents KV reads. HTTP successes always carry a page.
        // Validate edited recordings before sending data through the worker pipes.
        if let Ok((url, body)) = &exchange.response {
            let body = body.as_ref().ok_or("expected a string response body")?;
            if body.len() > crate::scrape::PAGE_LIMIT {
                return Err("decoded response exceeds 8 MiB".into());
            }
            if url.len() > super::host::URL_LIMIT {
                return Err("final URL too long".into());
            }
            for target in [request, url] {
                let url = reqwest::Url::parse(target).map_err(|e| e.to_string())?;
                if !matches!(url.scheme(), "http" | "https")
                    || !url.username().is_empty()
                    || url.password().is_some()
                {
                    return Err("expected an HTTP(S) URL without credentials".into());
                }
                let host = url.host_str().unwrap_or_default();
                if !hosts.iter().any(|h| h == host) {
                    return Err(super::host::undeclared_host(host));
                }
            }
        } else if line.len() > super::worker::FRAME {
            return Err("recorded error exceeds the worker message limit".into());
        }
        Ok(exchange)
    }
}
