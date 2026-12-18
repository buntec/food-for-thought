use axum::{
    Router,
    http::{HeaderMap, StatusCode},
    response::Redirect,
    routing::get,
};
use fft_core::{
    http::HttpClient,
    plugins::{Hook, Host, Plugins},
    storage::Storage,
};
use serde_json::{Value, json};
use std::{
    fs,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tempfile::TempDir;

struct Fixture {
    root: TempDir,
    plugins: Plugins,
    host: Host,
    url: String,
}
impl Fixture {
    async fn new(router: Router) -> Self {
        let root = tempfile::tempdir().unwrap();
        let plugins = Plugins::new(root.path(), env!("CARGO_BIN_EXE_fft").into());
        fs::create_dir(root.path().join("plugins")).unwrap();
        let host = Host::new(
            HttpClient::new().unwrap(),
            Storage::open(root.path()).await.unwrap(),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self {
            root,
            plugins,
            host,
            url,
        }
    }
    async fn run(&self, name: &str, code: &str) -> Result<Value, String> {
        let path = self.root.path().join(format!("plugins/{name}.lua"));
        fs::write(path,format!("local hosts={{'127.0.0.1'}}\nreturn {{api_version=1,name='{name}',hosts=hosts,fetch=function(ctx)\n{code}\nend}}")).unwrap();
        self.plugins
            .invoke(
                &self.host,
                name,
                Hook::Fetch,
                &json!({"url":self.url}),
                &Value::Null,
            )
            .await
            .map_err(|e| e.to_string())
    }
}

#[tokio::test]
async fn pages_and_revalidation() {
    let hits = Arc::new(AtomicUsize::new(0));
    let count = hits.clone();
    let f=Fixture::new(Router::new()
        .route("/",get(||async{Redirect::temporary("/page")}))
        .route("/page",get(move|headers:HeaderMap|{
            let count=count.clone();
            async move{
                if headers.get("if-none-match").is_some_and(|h|h=="\"abc\""){
                    count.fetch_add(1,Ordering::Relaxed);
                    return (StatusCode::NOT_MODIFIED,[("etag","\"abc\"")],"")
                }
                tokio::time::sleep(Duration::from_millis(650)).await;
                (StatusCode::OK,[("etag","\"abc\"")],"<base href='/posts/'><article><a href='item'>One &amp; <b>two</b></a></article>")
            }
        }))).await;
    for _ in 0..2 {
        let result = f
            .run(
                "site",
                r#"
local page=ctx.http.get(ctx.config.url)
assert(page:url()==ctx.config.url.."/page" and #page:text()>0)
local doc=page:html()
assert(doc:select_one(".missing")==nil)
assert(not pcall(function() doc:select(string.rep("a",1025)) end))
assert(not pcall(function() doc:select("[") end))
local results={}
for _,article in doc:select("article") do
  local a=article:select_one("a[href]")
  table.insert(results,{title=a:text(),raw=a:attr("href"),url=a:link("href")})
end
return results"#,
            )
            .await
            .unwrap();
        assert_eq!(
            result,
            json!([{"title":"One & two","raw":"item","url":format!("{}/posts/item",f.url)}])
        );
    }
    assert_eq!(hits.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn permissions_before_every_request() {
    let forbidden = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = format!(
        "http://localhost:{}/",
        forbidden.local_addr().unwrap().port()
    );
    let redirect = target.clone();
    let f = Fixture::new(
        Router::new()
            .route("/", get(|| async { Redirect::temporary("/next") }))
            .route(
                "/next",
                get(move || async move { Redirect::temporary(&redirect) }),
            ),
    )
    .await;
    for url in [target, f.url.clone()] {
        let code = format!("hosts[2]='localhost'\nctx.http.get('{url}')");
        let err = f.run("site", &code).await.unwrap_err();
        assert!(
            err.contains("site.lua:4:") && err.contains("undeclared host: localhost"),
            "{err}"
        );
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(20), forbidden.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn storage_and_json() {
    let f = Fixture::new(Router::new()).await;
    f.run(
        "site",
        r#"
assert(ctx.kv.get('k')==nil)
ctx.kv.set('k',string.rep('a',65534))
ctx.kv.set('x','')
assert(not pcall(ctx.kv.set,'k',string.rep('a',65535)))
assert(not pcall(ctx.kv.set,'y',''))
assert(not pcall(ctx.kv.set,'',''))
assert(not pcall(ctx.kv.set,string.rep('a',257),''))
"#,
    )
    .await
    .unwrap();
    f.run("other", "assert(ctx.kv.get('k')==nil)")
        .await
        .unwrap();
    let result = f
        .run(
            "site",
            r#"
assert(#ctx.kv.get('k')==65534)
ctx.kv.set('k',nil)
assert(ctx.kv.get('k')==nil)
ctx.log('ok')
assert(ctx.date('Thu, 01 Jan 1970 00:00:00 +0000')==0)
assert(ctx.date('1970-01-01T01:00:01+01:00')==1)
assert(not pcall(ctx.date,'bad'))
local v=ctx.json.decode('[1,null,{"a":true},[]]')
assert(v[2]==ctx.json.null)
local a=ctx.json.decode('[1]')
a[1]=nil
assert(ctx.json.encode(a)=='[]')
assert(ctx.json.encode(setmetatable({},{}))=='{}')
assert(not pcall(ctx.json.decode,'{'))
return ctx.json.decode(ctx.json.encode(v))
"#,
        )
        .await
        .unwrap();
    assert_eq!(result, json!([1,null,{"a":true},[]]));
}

#[tokio::test]
async fn limits() {
    let f = Fixture::new(
        Router::new()
            .route("/large", get(|| async { "x".repeat(8 * 1024 * 1024 + 1) }))
            .route("/page", get(|| async { "x".repeat(6 * 1024 * 1024) })),
    )
    .await;
    let error = f
        .run(
            "site",
            r#"
local p=ctx.http.get(ctx.config.url..'/page')
local docs={}
for i=1,30 do docs[i]=p:html() end
"#,
        )
        .await
        .unwrap_err();
    assert!(
        error.contains("memory limit") || error.contains("time limit"),
        "{error}"
    );
    for (code, expected) in [
        ("ctx.http.get(ctx.config.url..'/large')", "size limit"),
        (
            "local pages={} for i=1,16 do pages[i]=ctx.http.get(ctx.config.url..'/page') end",
            "memory limit",
        ),
        ("for i=1,129 do pcall(ctx.kv.get,'x') end", "call limit"),
        ("ctx.log(string.rep('a',4097))", "too long"),
        ("ctx.http.get(string.rep('x',8193))", "too long"),
        ("return string.rep('a',1048576)", "JSON size"),
        ("local a={} a.x=a return a", "depth"),
        ("return table.create(65536,true)", "item limit"),
        ("while true do ctx.json.decode('[1,2,3]') end", "time limit"),
    ] {
        let err = f.run("site", code).await.unwrap_err();
        assert!(err.contains(expected), "{code}: {err}");
    }
}

#[tokio::test]
async fn cumulative_io_budget() {
    let f = Fixture::new(Router::new().route(
        "/",
        get(|| async {
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(20)).await;
            tokio::time::resume();
            "ok"
        }),
    ))
    .await;
    let err = f
        .run(
            "site",
            "for i=1,2 do pcall(ctx.http.get,ctx.config.url) end",
        )
        .await
        .unwrap_err();
    assert!(err.contains("I/O time limit"), "{err}");
}

#[tokio::test]
async fn transform_inputs_and_output() {
    let f = Fixture::new(Router::new()).await;
    fs::write(
        f.root.path().join("plugins/change.lua"),
        r#"
return {api_version=1,name="change",hosts={},transform=function(ctx,entry)
  entry.title=ctx.config.prefix..entry.title
  return entry
end}"#,
    )
    .unwrap();
    let result = f
        .plugins
        .invoke(
            &f.host,
            "change",
            Hook::Transform,
            &json!({"prefix":"A "}),
            &json!({"title":"story"}),
        )
        .await
        .unwrap();
    assert_eq!(result, json!({"title":"A story"}));
    let large = json!("x".repeat(2 * 1024 * 1024));
    let err = f
        .plugins
        .invoke(&f.host, "change", Hook::Transform, &Value::Null, &large)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("input size limit"));
}
