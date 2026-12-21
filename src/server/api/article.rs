use super::*;
use tokio::sync::Semaphore;

static JOBS: Semaphore = Semaphore::const_new(2);

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(super) struct EntryDetail {
    entry: entries::Entry,
    content_html: Option<String>,
}

pub(super) async fn detail(
    Extension(db): Db,
    Extension(http): Http,
    Path(id): Path<i64>,
) -> Reply<EntryDetail> {
    // Queue before loading a body. A disconnected client cannot release
    // the permit while its blocking job is still running.
    let permit = JOBS.acquire().await.map_err(|_| Code::Internal)?;
    let article = db.article(id).await?.ok_or(Code::NotFound)?;
    // Release the reader before parsing publisher HTML.
    let (article, content_html) = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let html = article.content_html(&http);
        (article, html)
    })
    .await
    .map_err(|err| {
        tracing::error!(%err, "article worker failed");
        Code::Internal
    })?;
    Ok(Json(EntryDetail {
        entry: entries::Entry::from(article),
        content_html,
    }))
}
