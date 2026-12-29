use std::{convert::Infallible, sync::Arc, time::Duration};

use axum::{
    Extension,
    http::{HeaderMap, StatusCode, header},
    response::{
        IntoResponse, Response, Sse,
        sse::{Event, KeepAlive},
    },
};
use futures_util::stream;
use tokio::sync::{broadcast, watch};

use super::{Storage, access::Policy};

#[derive(Debug, Clone, Copy, serde::Serialize, PartialEq)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum LibraryEvent {
    Reload,
    Feeds,
    Entries { added: i64 },
    State,
    Transforms,
    Fetch { feed_id: i64, active: bool },
    Refresh { completed: i64, failed: i64 },
}

pub(super) type Events = broadcast::Sender<LibraryEvent>;

pub(super) struct Counters {
    feeds: i64,
    added: i64,
    edited: i64,
    flags: i64,
    refreshed: i64,
    failed: i64,
    transforms: i64,
}

impl Counters {
    pub(super) async fn read(db: &Storage) -> Result<Self, crate::storage::StorageError> {
        const SQL: &str = "SELECT feeds,added,edited,flags,refreshed,failed,transforms
                           FROM library_changes WHERE singleton=1";
        db.read(|conn| {
            conn.query_row(SQL, [], |row| {
                Ok(Self {
                    feeds: row.get(0)?,
                    added: row.get(1)?,
                    edited: row.get(2)?,
                    flags: row.get(3)?,
                    refreshed: row.get(4)?,
                    failed: row.get(5)?,
                    transforms: row.get(6)?,
                })
            })
        })
        .await
    }

    pub(super) fn publish(&self, previous: &Self, events: &Events) {
        use LibraryEvent::*;
        if self.feeds != previous.feeds {
            let _ = events.send(Feeds);
        }
        if self.added != previous.added || self.edited != previous.edited {
            let _ = events.send(Entries {
                added: self.added - previous.added,
            });
        }
        if self.flags != previous.flags {
            let _ = events.send(State);
        }
        if self.transforms != previous.transforms {
            let _ = events.send(Transforms);
        }
        if self.refreshed != previous.refreshed {
            let _ = events.send(Refresh {
                completed: self.refreshed - previous.refreshed,
                failed: self.failed - previous.failed,
            });
        }
    }
}

pub(super) async fn monitor(
    initial: Counters,
    db: Storage,
    events: Events,
    mut stop: watch::Receiver<()>,
) {
    let mut previous = Some(initial);
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = stop.changed() => return,
            _ = tick.tick() => {}
        }
        match Counters::read(&db).await {
            Ok(current) => {
                if let Some(old) = &previous {
                    current.publish(old, &events);
                } else {
                    // Refresh all views after a read failure.
                    let _ = events.send(LibraryEvent::Reload);
                }
                previous = Some(current);
            }
            Err(error) => {
                tracing::warn!(%error, "cannot read library changes");
                previous = None;
            }
        }
    }
}

pub(super) async fn subscribe(
    Extension(events): Extension<Events>,
    Extension(stop): Extension<watch::Receiver<()>>,
    Extension(policy): Extension<Arc<Policy>>,
    headers: HeaderMap,
) -> Response {
    // The response never ends, and browsers open few connections to one server. An
    // article could use them all up with images from here.
    let accepted = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok());
    if !accepted.is_some_and(|v| v.contains("text/event-stream")) {
        return StatusCode::NOT_ACCEPTABLE.into_response();
    }
    let state = (events.subscribe(), stop, policy, headers, true);
    let stream = stream::unfold(
        state,
        |(mut rx, mut stop, policy, headers, first)| async move {
            let event = loop {
                let next = tokio::select! {
                    biased;
                    _ = stop.changed() => return None,
                    _ = std::future::ready(()), if first => Some(LibraryEvent::Reload),
                    result = rx.recv() => match result {
                        Ok(event) => Some(event),
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            rx = rx.resubscribe();
                            Some(LibraryEvent::Reload)
                        }
                        Err(broadcast::error::RecvError::Closed) => return None,
                    },
                    _ = tokio::time::sleep(Duration::from_secs(1)) => None,
                };
                // Even the initial frame can be delayed after the request guard.
                if !policy.still_allowed(&headers).await || stop.has_changed().unwrap_or(true) {
                    return None;
                }
                if let Some(event) = next {
                    break event;
                }
            };
            let frame = Event::default()
                .json_data(event)
                .expect("serializable library event");
            Some((
                Ok::<_, Infallible>(frame),
                (rx, stop, policy, headers, false),
            ))
        },
    );
    (
        [("x-accel-buffering", "no"), ("cache-control", "no-store")],
        // A named event, as scripts cannot see the default comment. Its absence
        // tells the reader that the connection died without an error.
        Sse::new(stream)
            .keep_alive(KeepAlive::new().event(Event::default().event("ping").data("1"))),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use futures_util::StreamExt;

    #[tokio::test]
    async fn lag_discards_stale_messages_then_resumes() {
        let events = Events::new(1);
        let (stop, stopped) = watch::channel(());
        let config = crate::server::Listener::local(8003);
        let dir = tempfile::tempdir().unwrap();
        let address = config.bind;
        let policy = config.policy(address, dir.path()).unwrap();
        let mut body = subscribe(
            Extension(events.clone()),
            Extension(stopped),
            Extension(policy),
            HeaderMap::from_iter([(
                header::ACCEPT,
                HeaderValue::from_static("text/event-stream"),
            )]),
        )
        .await
        .into_body()
        .into_data_stream();
        let reload = body.next().await.unwrap().unwrap();
        assert_eq!(reload, "data: {\"type\":\"reload\"}\n\n");
        events.send(LibraryEvent::Feeds).unwrap();
        events.send(LibraryEvent::State).unwrap();
        assert_eq!(body.next().await.unwrap().unwrap(), reload);
        events.send(LibraryEvent::Feeds).unwrap();
        assert_eq!(
            body.next().await.unwrap().unwrap(),
            "data: {\"type\":\"feeds\"}\n\n"
        );
        tokio::time::pause();
        assert_eq!(
            body.next().await.unwrap().unwrap(),
            "event: ping\ndata: 1\n\n"
        );
        tokio::time::resume();
        stop.send(()).unwrap();
        assert!(body.next().await.is_none());
    }
}
