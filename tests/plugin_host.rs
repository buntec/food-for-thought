use axum::{
    Router,
    http::{HeaderMap, StatusCode},
    response::Redirect,
    routing::get,
};
use fft_core::{
    http::HttpClient,
    plugins::{Hook, Host, PluginError, Plugins},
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
        self.invoke(name, code).await.map_err(|e| e.to_string())
    }

    async fn invoke(&self, name: &str, code: &str) -> Result<Value, PluginError> {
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
assert(ctx.json.encode(doc:select(".missing"))=="[]")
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
assert(not pcall(ctx.kv.set,'k'))
assert(not pcall(ctx.kv.set,'k',nil,'extra'))
assert(not pcall(ctx.kv.set,'k',1))
assert(not pcall(ctx.kv.get,1))
assert(#ctx.kv.get('k')==65534)
ctx.kv.set('k',nil)
assert(ctx.kv.get('k')==nil)
ctx.log('ok')
assert(ctx.date('Thu, 01 Jan 1970 00:00:00 +0000')==0)
assert(ctx.date('1970-01-01T01:00:01+01:00')==1)
assert(ctx.date('1970-01-02')==86400)
assert(ctx.date('1970-01-01T10:00')==36000)
assert(ctx.date('1970-01-01T10:00:00+0100')==32400)
assert(ctx.date('1970-01-01 10:00Z')==36000)
assert(ctx.date('1970-01-01T10:00-01:00')==39600)
assert(not pcall(ctx.date,'bad'))
local v=ctx.json.decode('[1,null,{"a":true},[]]')
assert(v[2]==ctx.json.null)
local a=table.clone(ctx.json.decode('[1]'))
assert(ctx.json.encode(a)=='[1]')
a[1]=nil
assert(ctx.json.encode(a)=='[]')
assert(ctx.json.encode(setmetatable({},{}))=='{}')
assert(not pcall(ctx.json.decode,'{'))
local huge=string.rep("x",900000)
for _,v in {table.create(90,huge),table.create(90,{[huge]=true})} do
    local ok,err=pcall(ctx.json.encode,v)
    assert(not ok and err:find("JSON size limit"))
end
return ctx.json.decode(ctx.json.encode(v))
"#,
        )
        .await
        .unwrap();
    assert_eq!(result, json!([1,null,{"a":true},[]]));
}

#[tokio::test]
async fn hook_result_conversion_names_the_invalid_field() {
    let f = Fixture::new(Router::new().route("/", get(|| async { "<a>Story</a>" }))).await;
    for (item, path, reason) in [
        ("{title=a}", "[2].title", "userdata"),
        ("{title=a.text}", "[2].title", "function"),
        ("{published_at=0/0}", "[2].published_at", "finite number"),
        (r#"{title="\255abc"}"#, "[2].title", "invalid UTF-8"),
        ("{title='x',5}", "[2]", "mix"),
        ("nil,{title='third'}", "[2]", "missing"),
        ("{content=string.rep('\\n',600000)}", "[2].content", "1 MiB"),
    ] {
        let code = format!(
            r#"
            local a = ctx.http.get(ctx.config.url):html():select_one("a")
            return {{entries={{{{title="ok"}},{item}}}}}
        "#
        );
        let err = f.run("site", &code).await.unwrap_err();
        assert!(
            err.contains(&format!("fetch.entries{path}:")) && err.contains(reason),
            "{err}"
        );
    }
    let err = f
        .run(
            "site",
            "return {entries=table.create(40,{content=string.rep('x',30000)})}",
        )
        .await
        .unwrap_err();
    assert!(
        err.contains("fetch.entries[35].content:") && err.contains("1 MiB"),
        "{err}"
    );
    let err = f
        .run("site", "return ctx.json.encode({a={true,function() end}})")
        .await
        .unwrap_err();
    assert!(
        err.contains("ctx.json.encode.a[2]:") && err.contains("function"),
        "{err}"
    );
}

#[tokio::test]
async fn limits() {
    let f = Fixture::new(
        Router::new()
            .route("/nodes", get(|| async { "<br>".repeat(40000) }))
            .route("/small", get(|| async { "<br>".repeat(100) }))
            .route("/full", get(|| async { "x".repeat(8 * 1024 * 1024) }))
            .route("/large", get(|| async { "x".repeat(8 * 1024 * 1024 + 1) }))
            .route("/page", get(|| async { "x".repeat(6 * 1024 * 1024) })),
    )
    .await;
    for (code, expected) in [
        // The 160 KiB source fits beside seven retained 8 MiB pages. Its
        // 40,000 DOM nodes push the worker over the remaining 8 MiB. Luau frees
        // the pages early unless they are used afterwards.
        (
            r#"
local pages={}
for i=1,7 do pages[i]=ctx.http.get(ctx.config.url..'/full') end
local page=ctx.http.get(ctx.config.url..'/nodes')
page:html()
return #pages
"#,
            "host memory limit",
        ),
        (
            "local p=ctx.http.get(ctx.config.url..'/small') while true do p:html() end",
            "time limit",
        ),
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

#[tokio::test]
async fn discarded_pages_and_documents_are_collected() {
    let f = Fixture::new(
        Router::new()
            .route("/page", get(|| async { "x".repeat(1024 * 1024) }))
            // Exercise larger DOMs in optimized builds under the same VM timer.
            .route(
                "/article",
                get(|| async {
                    "<p><a href='/post'>Hello</a></p>".repeat(if cfg!(debug_assertions) {
                        50
                    } else {
                        1000
                    })
                }),
            ),
    )
    .await;
    f.run(
        "gc",
        r#"
for i=1,100 do ctx.http.get(ctx.config.url.."/page") end
"#,
    )
    .await
    .unwrap();
    f.run(
        "gc",
        r#"
local page=ctx.http.get(ctx.config.url.."/article")
for i=1,100 do local doc=page:html() end
"#,
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn waiting_requests_leave_execution_slots_free() {
    use tokio::sync::Semaphore;
    let started = Arc::new(Semaphore::new(0));
    let signal = started.clone();
    let f = Fixture::new(Router::new().route(
        "/",
        get(move || {
            signal.add_permits(1);
            std::future::pending::<String>()
        }),
    ))
    .await;
    f.run("quick", "return true").await.unwrap();
    let slow = async {
        tokio::join!(
            f.run("one", "ctx.http.get(ctx.config.url)"),
            f.run("two", "ctx.http.get(ctx.config.url)"),
            f.run("three", "ctx.http.get(ctx.config.url)"),
            f.run("four", "ctx.http.get(ctx.config.url)"),
        )
    };
    let quick = async {
        let _started = tokio::time::timeout(Duration::from_secs(5), started.acquire_many(4))
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(1), f.plugins.load("quick"))
            .await
            .unwrap()
            .unwrap();
    };
    tokio::select! {
        _ = slow => panic!("hanging requests ended early"),
        _ = quick => {}
    }
}

#[tokio::test]
async fn rate_limits_and_string_errors() {
    let f = Fixture::new(
        Router::new()
            .route(
                "/",
                get(|| async { (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "42")]) }),
            )
            .route(
                "/busy",
                get(|| async { (StatusCode::SERVICE_UNAVAILABLE, [("retry-after", "60")]) }),
            )
            .route("/plain", get(|| async { StatusCode::TOO_MANY_REQUESTS })),
    )
    .await;
    f.run(
        "site",
        r#"
local ok,e=pcall(ctx.http.get,ctx.config.url)
assert(not ok and type(e)=="string" and e:find("429") and not e:find("\n"))
ctx.log(e)
ctx.log("failed: "..e)
for _,func in {ctx.date,ctx.json.decode,ctx.kv.get} do
    local success,msg=pcall(func,"")
    assert(not success and type(msg)=="string")
end
"#,
    )
    .await
    .unwrap();
    for (code, status, seconds) in [
        ("ctx.http.get(ctx.config.url)", 429, Some(42)),
        ("ctx.http.get(ctx.config.url..'/plain')", 429, None),
        (
            "pcall(ctx.http.get,ctx.config.url..'/busy') ctx.http.get(ctx.config.url)",
            503,
            Some(60),
        ),
    ] {
        let err = f.invoke("site", code).await.unwrap_err();
        assert!(err.to_string().contains("site.lua:3:"), "{err}");
        let limit = err.rate_limit.unwrap();
        assert_eq!(limit.status.as_u16(), status);
        assert_eq!(limit.retry_after, seconds.map(Duration::from_secs));
    }
}

#[tokio::test]
async fn decoded_pages() {
    let latin = [("content-type", "text/html; charset=iso-8859-1")];
    let f = Fixture::new(
        Router::new()
            .route(
                "/latin",
                get(move || async move { (latin, b" caf\xe9".to_vec()) }),
            )
            .route(
                "/meta",
                get(|| async { b"<meta charset=windows-1252><p>caf\xe9".to_vec() }),
            )
            .route(
                "/json",
                get(move || async move { (latin, "\u{feff}[\"café\"]") }),
            )
            .route(
                "/expanded",
                get(move || async move { (latin, vec![0xe9; 5 * 1024 * 1024]) }),
            ),
    )
    .await;
    f.run(
        "charset",
        r#"
local base=ctx.config.url
assert(ctx.http.get(base.."/latin"):text()==" café")
local doc=ctx.http.get(base.."/meta"):html()
assert(doc:select_one("p"):text()=="café")
local ok,err=pcall(function() doc:select("[") end)
assert(not ok and type(err)=="string")
assert(ctx.json.decode(ctx.http.get(base.."/json"):text())[1]=="café")
local ok,err=pcall(ctx.http.get,base.."/expanded")
assert(not ok and err:find("size limit"))
"#,
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn document_queries_follow_repaired_tree_order() {
    let f = Fixture::new(Router::new().route(
        "/",
        get(|| async {
            // HTML moves the misplaced link before the table.
            "<table><tr><td><a>second</a></td></tr><a>first</a></table>"
        }),
    ))
    .await;
    f.run(
        "order",
        r#"
local doc = ctx.http.get(ctx.config.url):html()
assert(doc:select_one("html") and doc:select_one("a"):text() == "first")
local links = doc:select("a")
assert(#links == 2 and links[1]:text() == "first" and links[2]:text() == "second")
"#,
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn json_preserves_literal_number_keys_and_numeric_values() {
    let f = Fixture::new(Router::new()).await;
    let result = f
        .run(
            "numbers",
            r#"
local data=ctx.json.decode('[{"$serde_json::private::Number":"42"},1.25,-3,1e-2]')
assert(data[1]["$serde_json::private::Number"]=="42")
return ctx.json.decode(ctx.json.encode(data))
"#,
        )
        .await
        .unwrap();
    assert_eq!(
        result,
        json!([{"$serde_json::private::Number":"42"},1.25,-3,0.01])
    );
    let config = json!({"$serde_json::private::Number":"7"});
    fs::write(
        f.root.path().join("plugins/echo.lua"),
        r#"
return {name="echo",api_version=1,hosts={},fetch=function(ctx) return ctx.config end}
"#,
    )
    .unwrap();
    assert_eq!(
        f.plugins
            .invoke(&f.host, "echo", Hook::Fetch, &config, &Value::Null)
            .await
            .unwrap(),
        config
    );
}
