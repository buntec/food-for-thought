//! Services shared by plugin invocations in the parent process.
use crate::scrape::page_text;
use crate::{
    http::{HttpClient, RateLimit},
    storage::Storage,
};
use reqwest::{StatusCode, Url, header::*};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    ops::ControlFlow,
    sync::{Arc, Mutex},
};

pub(super) const QUOTA: usize = 64 * 1024;
pub(super) const URL_LIMIT: usize = 8192;
pub(super) const CACHE_BYTES: usize = 16 * 1024 * 1024;
pub(super) const CACHE_PAGES: usize = 32;

#[derive(Clone)]
pub struct Host {
    http: HttpClient,
    backend: Backend,
    cache: Arc<Mutex<VecDeque<Arc<Cached>>>>,
}

#[derive(Clone)]
enum Backend {
    Library(Storage),
    Test(Arc<Mutex<super::trial::Trial>>),
}

struct Cached {
    request: String,
    url: Url,
    validators: HeaderMap,
    body: String,
}

#[derive(Serialize, Deserialize)]
pub(super) enum Request {
    Get { url: String, hosts: Vec<String> },
    Read(String),
    Write(String, Option<String>),
    Log(String),
}

// A page carries the final URL and body. KV reads use only the body.
pub(super) type Reply = Result<(String, Option<String>), String>;

pub(super) fn undeclared_host(host: &str) -> String {
    format!("undeclared host: {host}. Add it to hosts in the plugin")
}

/// Whether a plugin may reach this address. Check every redirect too.
pub(crate) fn declares(hosts: &[String], url: &Url) -> bool {
    url.host_str()
        .is_some_and(|host| hosts.iter().any(|h| h == host))
}

impl Host {
    pub fn new(http: HttpClient, db: Storage) -> Self {
        Self {
            http,
            backend: Backend::Library(db),
            cache: Default::default(),
        }
    }

    pub fn trial(http: HttpClient, trial: Arc<Mutex<super::trial::Trial>>) -> Self {
        Self {
            http,
            backend: Backend::Test(trial),
            cache: Default::default(),
        }
    }

    async fn get(
        &self,
        request: String,
        hosts: Vec<String>,
        approval: Option<&super::Approval>,
        rate_limit: &mut Option<RateLimit>,
    ) -> Reply {
        let cached = self
            .cache
            .lock()
            .unwrap()
            .iter()
            .find(|c| c.request == request)
            .cloned();
        let scoped = cached.as_ref().map(|c| (&c.url, c.validators.clone()));
        let response = match self
            .http
            .trusting(hosts.iter().map(String::as_str))
            .get_until(&request, scoped, |url, _| {
                let host = url.host_str().unwrap_or_default().to_owned();
                let declared = declares(&hosts, url);
                async move {
                    if !declared {
                        return Some(undeclared_host(&host));
                    }
                    if let Some(cap) = approval
                        && !cap.allows(&host).await
                    {
                        return Some(format!(
                            "unapproved host: {host}. {}",
                            super::files::approval_hint(cap.link)
                        ));
                    }
                    None
                }
            })
            .await
            .map_err(|e| e.to_string())?
        {
            ControlFlow::Break(error) => return Err(error),
            ControlFlow::Continue(response) => response,
        };
        if let Some(limit) = response.rate_limit()
            && rate_limit.is_none_or(|old| old.retry_after <= limit.retry_after)
        {
            *rate_limit = Some(limit);
        }
        let url = &response.url;
        if url.as_str().len() > URL_LIMIT {
            return Err("final URL too long".into());
        }
        let revalidated = response.status == StatusCode::NOT_MODIFIED;
        let hit = cached.filter(|c| revalidated && c.url == *url);
        let (body, mut validators) = if let Some(hit) = hit {
            (hit.body.clone(), hit.validators.clone())
        } else if response.status.is_success() {
            (page_text(&response)?, HeaderMap::new())
        } else {
            return Err(format!("HTTP {}", response.status));
        };
        let headers = response.headers;
        for (from, to) in [(ETAG, IF_NONE_MATCH), (LAST_MODIFIED, IF_MODIFIED_SINCE)] {
            if let Some(value) = headers.get(from)
                && value.len() <= 1024
            {
                validators.insert(to, value.clone());
            }
        }
        let no_store = headers.get_all(CACHE_CONTROL).iter().any(|v| {
            v.to_str()
                .unwrap_or("no-store")
                .split(',')
                .any(|s| s.trim().eq_ignore_ascii_case("no-store"))
        });
        let mut cache = self.cache.lock().unwrap();
        cache.retain(|c| c.request != request);
        if !no_store && !validators.is_empty() && (revalidated || response.status == StatusCode::OK)
        {
            cache.push_front(Arc::new(Cached {
                request,
                url: url.clone(),
                validators,
                body: body.clone(),
            }));
            while cache.len() > CACHE_PAGES
                || cache.iter().map(|c| c.body.len()).sum::<usize>() > CACHE_BYTES
            {
                cache.pop_back();
            }
        }
        Ok((url.to_string(), Some(body)))
    }

    pub(super) async fn serve(
        &self,
        name: &str,
        request: Request,
        line: usize,
        approval: Option<&super::Approval>,
        rate_limit: &mut Option<RateLimit>,
    ) -> Reply {
        let db = match &self.backend {
            Backend::Library(db) => db,
            Backend::Test(state) => {
                let Request::Get { url, hosts } = request else {
                    return state.lock().unwrap().local(request);
                };
                if let Some(reply) = state.lock().unwrap().replay(&url, &hosts, line) {
                    return reply;
                }
                let reply = self.get(url.clone(), hosts, approval, rate_limit).await;
                return state.lock().unwrap().record(url, reply, line);
            }
        };
        let plugin = name.to_owned();
        let result = match request {
            Request::Get { url, hosts } => return self.get(url, hosts, approval, rate_limit).await,
            Request::Log(message) => {
                tracing::info!(%plugin,?message,"plugin");
                None
            }
            Request::Read(key) => db
                .read(move |conn| {
                    conn.query_row(
                        "SELECT value FROM plugin_kv WHERE plugin=? AND key=?",
                        params![plugin, key],
                        |r| r.get(0),
                    )
                    .optional()
                })
                .await
                .map_err(|e| e.to_string())?,
            Request::Write(key, value) => {
                // Replace under BEGIN IMMEDIATE. Dropping the transaction on
                // overflow restores the old value, even across fft processes.
                let accepted = db
                    .write(move |conn| {
                        let tx = conn.transaction()?;
                        tx.execute(
                            "DELETE FROM plugin_kv WHERE plugin=? AND key=?",
                            params![plugin, key],
                        )?;
                        if let Some(value) = value {
                            let used: i64 = tx.query_row(
                                "SELECT coalesce(sum(length(cast(key AS blob))
                                               + length(cast(value AS blob))), 0)
                             FROM plugin_kv WHERE plugin=?",
                                [&plugin],
                                |r| r.get(0),
                            )?;
                            if used as usize + key.len() + value.len() > QUOTA {
                                return Ok(false);
                            }
                            tx.execute(
                                "INSERT INTO plugin_kv(plugin,key,value) VALUES (?,?,?)",
                                params![plugin, key, value],
                            )?;
                        }
                        tx.commit()?;
                        Ok(true)
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                if !accepted {
                    return Err("plugin storage size limit exceeded".into());
                }
                None
            }
        };
        Ok((String::new(), result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, routing::get};

    #[tokio::test]
    async fn cache_bounds_and_no_store() {
        let router = Router::new()
            .route(
                "/private",
                get(|| async { ([(ETAG, "tag"), (CACHE_CONTROL, "no-store")], "private") }),
            )
            .route(
                "/large",
                get(|| async { ([(ETAG, "tag")], "a".repeat(6 * 1024 * 1024)) }),
            )
            .route("/small", get(|| async { ([(ETAG, "tag")], "a") }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let host = Host::new(
            HttpClient::new().unwrap(),
            Storage::open(dir.path()).await.unwrap(),
        );
        let fetch = |path: &str| {
            let url = format!("{base}/{path}");
            let host = &host;
            async move {
                host.get(url, vec!["127.0.0.1".into()], None, &mut None)
                    .await
            }
        };
        fetch("private").await.unwrap();
        assert!(host.cache.lock().unwrap().is_empty());
        for i in 0..33 {
            fetch(&format!("small?{i}")).await.unwrap();
        }
        assert_eq!(host.cache.lock().unwrap().len(), 32);
        for i in 0..3 {
            fetch(&format!("large?{i}")).await.unwrap();
        }
        assert_eq!(host.cache.lock().unwrap().len(), 2);
        let error = host
            .get(format!("{base}/large?2"), vec![], None, &mut None)
            .await
            .unwrap_err();
        assert!(error.contains("undeclared host"));
    }
}
