#![cfg(feature = "e2e")]

use std::{
    fs::{self, File},
    net::{IpAddr, SocketAddr, TcpListener, UdpSocket},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use reqwest::{Client, StatusCode, header};
use serde_json::json;
use tempfile::TempDir;
use thirtyfour::extensions::cdp::ChromeDevTools;
use thirtyfour::prelude::*;
use tokio::sync::Mutex;

struct TestServer {
    _directory: TempDir,
    child: Child,
    base_url: String,
    browser_url: String,
    webdriver_url: String,
    operator_token: String,
    artifacts: PathBuf,
}

static SERVER: OnceLock<Mutex<Option<TestServer>>> = OnceLock::new();

async fn server() -> Result<tokio::sync::MutexGuard<'static, Option<TestServer>>> {
    let cell = SERVER.get_or_init(|| Mutex::new(None));
    let mut guard = cell.lock().await;
    if guard.is_none() {
        let started = TestServer::start().await?;
        guard.replace(started);
    }
    Ok(guard)
}

impl TestServer {
    async fn start() -> Result<Self> {
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            rustls::crypto::aws_lc_rs::default_provider()
                .install_default()
                .map_err(|_| anyhow::anyhow!("failed to install the AWS-LC TLS provider"))?;
        }
        let port = std::env::var("CASTERM_E2E_PORT")
            .context("CASTERM_E2E_PORT must be set by tests/e2e.sh")?
            .parse::<u16>()?;
        ensure!(
            (64500..=64999).contains(&port),
            "E2E server port is outside the reserved range"
        );
        let listener = TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], port)))
            .with_context(|| format!("E2E server port {port} is already in use"))?;
        drop(listener);

        let artifacts = std::env::var_os("CASTERM_E2E_ARTIFACT_DIR")
            .map(PathBuf::from)
            .context("CASTERM_E2E_ARTIFACT_DIR must point outside the checkout")?;
        fs::create_dir_all(&artifacts)?;
        let directory = tempfile::Builder::new()
            .prefix("casterm-e2e-")
            .tempdir_in(&artifacts)?;
        let database_path = directory.path().join("server.sqlite");
        let config_path = directory.path().join("server.yml");
        let config = serde_yaml::to_string(&json!({
            "server": { "address": "0.0.0.0", "port": port },
            "db": { "driver": "sqlite", "url": database_path.to_string_lossy() }
        }))?;
        fs::write(&config_path, config)?;

        let log = File::create(artifacts.join("server.log"))?;
        let port_arg = port.to_string();
        let child = Command::new(env!("CARGO_BIN_EXE_casterm"))
            .args([
                "--server",
                "user",
                "--config",
                config_path.to_str().context("config path is not UTF-8")?,
                "--port",
                port_arg.as_str(),
                "--address",
                "0.0.0.0",
                "--debug",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::from(log.try_clone()?))
            .stderr(Stdio::from(log))
            .spawn()?;

        let base_url = format!("http://127.0.0.1:{port}");
        let client = Client::builder().timeout(Duration::from_secs(2)).build()?;
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(response) = client
                .get(format!("{base_url}/server/healthz"))
                .send()
                .await
                && response.status().is_success()
            {
                break;
            }
            ensure!(
                Instant::now() < deadline,
                "server did not start within 30 seconds; see server.log"
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }

        let secrets: serde_yaml::Value =
            serde_yaml::from_str(&fs::read_to_string(directory.path().join("secrets.yml"))?)?;
        let operator_token = secrets
            .get("server")
            .and_then(|server| server.get("token"))
            .and_then(serde_yaml::Value::as_str)
            .context("server operator token was not created")?
            .to_owned();

        let webdriver_url = std::env::var("CASTERM_WEBDRIVER_URL")
            .context("CASTERM_WEBDRIVER_URL must be set by tests/e2e.sh")?;
        let browser_url = browser_url_for(&webdriver_url, port)?;
        Ok(Self {
            _directory: directory,
            child,
            base_url,
            browser_url,
            webdriver_url,
            operator_token,
            artifacts,
        })
    }

    fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn browser_url_for(webdriver_url: &str, app_port: u16) -> Result<String> {
    let webdriver = reqwest::Url::parse(webdriver_url)?;
    let webdriver_ip = webdriver
        .host_str()
        .context("WebDriver URL must use an IP address")?
        .parse::<IpAddr>()?;
    let webdriver_port = webdriver
        .port_or_known_default()
        .context("WebDriver URL must specify a port")?;
    let route = UdpSocket::bind("0.0.0.0:0")?;
    route.connect(SocketAddr::new(webdriver_ip, webdriver_port))?;
    let app_ip = route.local_addr()?.ip();
    Ok(format!("http://{}", SocketAddr::new(app_ip, app_port)))
}

async fn browser(server: &TestServer, javascript: bool) -> Result<WebDriver> {
    let status = reqwest::get(format!("{}/status", server.webdriver_url))
        .await
        .context("WebDriver endpoint is unreachable from the test runner")?;
    ensure!(
        status.status().is_success(),
        "WebDriver endpoint returned {}",
        status.status()
    );
    let mut caps = DesiredCapabilities::chrome();
    caps.add_arg("--headless=new")?;
    caps.add_arg("--no-sandbox")?;
    caps.add_arg("--disable-dev-shm-usage")?;
    caps.add_arg("--window-size=375,812")?;
    if !javascript {
        caps.add_experimental_option(
            "prefs",
            json!({"profile.managed_default_content_settings.javascript": 2}),
        )?;
    }
    Ok(WebDriver::new(&server.webdriver_url, caps).await?)
}

const BROWSER_DIAGNOSTICS_SCRIPT: &str = r#"(() => {
  const state = { consoleErrors: [], failedRequests: [] };
  Object.defineProperty(window, "__castermE2E", { value: state });
  const stringify = (value) => {
    try { return typeof value === "string" ? value : JSON.stringify(value); }
    catch (_) { return String(value); }
  };
  const originalConsoleError = console.error.bind(console);
  console.error = (...args) => {
    state.consoleErrors.push(args.map(stringify).join(" "));
    originalConsoleError(...args);
  };
  window.addEventListener("error", (event) => {
    const target = event.target;
    if (target && target !== window) {
      state.failedRequests.push({ kind: "asset", url: target.currentSrc || target.href || target.src || target.tagName });
    } else {
      state.consoleErrors.push(event.message || "uncaught JavaScript error");
    }
  }, true);
  window.addEventListener("unhandledrejection", (event) => {
    state.consoleErrors.push(`unhandled rejection: ${stringify(event.reason)}`);
  });
  const originalFetch = window.fetch.bind(window);
  window.fetch = (...args) => originalFetch(...args).then((response) => {
    if (!response.ok) state.failedRequests.push({ kind: "fetch", status: response.status, url: response.url });
    return response;
  }).catch((error) => {
    state.failedRequests.push({ kind: "fetch", error: stringify(error) });
    throw error;
  });
  const originalOpen = XMLHttpRequest.prototype.open;
  XMLHttpRequest.prototype.open = function(method, url, ...args) {
    this.__castermE2ERequest = { method, url: String(url) };
    return originalOpen.call(this, method, url, ...args);
  };
  const originalSend = XMLHttpRequest.prototype.send;
  XMLHttpRequest.prototype.send = function(...args) {
    this.addEventListener("loadend", () => {
      if (this.status === 0 || this.status >= 400) {
        state.failedRequests.push({ kind: "xhr", status: this.status, request: this.__castermE2ERequest });
      }
    }, { once: true });
    return originalSend.apply(this, args);
  };
  return state;
})()"#;

async fn browser_diagnostics(driver: &WebDriver) -> Result<(Vec<String>, Vec<String>)> {
    let report: serde_json::Value = driver
        .execute(
            r#"(() => {
              const state = window.__castermE2E;
              if (!state) throw new Error("E2E diagnostics were not installed");
              const failedResources = performance.getEntriesByType("resource")
                .filter((entry) => entry.responseStatus >= 400)
                .map((entry) => ({ kind: "resource", status: entry.responseStatus, url: entry.name }));
              const navigation = performance.getEntriesByType("navigation")[0];
              if (navigation && navigation.responseStatus >= 400) {
                failedResources.push({ kind: "navigation", status: navigation.responseStatus, url: location.href });
              }
              return {
                consoleErrors: state.consoleErrors,
                failedRequests: [...state.failedRequests, ...failedResources]
              };
            })()"#,
            Vec::<serde_json::Value>::new(),
        )
        .await?
        .convert()?;
    let collect = |key: &str| {
        report[key]
            .as_array()
            .into_iter()
            .flatten()
            .map(serde_json::Value::to_string)
            .collect::<Vec<_>>()
    };
    Ok((collect("consoleErrors"), collect("failedRequests")))
}

async fn save_page(driver: &WebDriver, artifacts: &std::path::Path, name: &str) -> Result<String> {
    let html = driver.source().await?;
    fs::write(artifacts.join(format!("{name}.html")), &html)?;
    if let Ok(screenshot) = driver.screenshot_as_png().await {
        fs::write(artifacts.join(format!("{name}.png")), screenshot)?;
    }
    Ok(html)
}

#[tokio::test]
#[ignore = "on-demand browser E2E; run with tests/e2e.sh"]
async fn tier1_ssr_public_pages_metadata_routes_and_content_negotiation() -> Result<()> {
    let guard = server().await?;
    let fixture = guard.as_ref().context("test server was not initialized")?;
    let client = Client::new();
    let pages = [
        ("/", "CASTERM", "local shells"),
        (
            "/server/about",
            "About CASTERM",
            "unified terminal application",
        ),
        ("/server/help", "CASTERM help", "SSH"),
        (
            "/server/help/mcp",
            "CASTERM automation help",
            "does not expose an MCP endpoint",
        ),
        ("/server/privacy", "CASTERM privacy", "Browser access"),
        ("/server/terms", "CASTERM terms", "free software"),
        ("/server/dpo", "CASTERM data protection", "Contact"),
        ("/server/healthz", "CASTERM health", "Healthy"),
    ];
    for (route, title, content) in pages {
        let response = client
            .get(format!("{}{route}", fixture.base_url))
            .send()
            .await?;
        ensure!(
            response.status() == StatusCode::OK,
            "{route} did not return 200"
        );
        let html = response.text().await?;
        let name = route.trim_matches('/').replace('/', "-");
        fs::write(fixture.artifacts.join(format!("ssr-{name}.html")), &html)?;
        ensure!(
            html.contains("<!doctype html>"),
            "{route} did not return server-rendered HTML"
        );
        ensure!(
            html.contains(&format!("<title>{title}</title>")),
            "{route} has the wrong document title"
        );
        ensure!(
            html.contains("<html lang=\"en\""),
            "{route} omitted the document language"
        );
        ensure!(
            html.contains("<meta charset=\"utf-8\">"),
            "{route} omitted the charset"
        );
        ensure!(
            html.contains("name=\"viewport\""),
            "{route} omitted the viewport"
        );
        ensure!(
            html.contains(content),
            "{route} omitted its expected page content"
        );
        ensure!(
            !html.contains("id=\"app\""),
            "{route} returned a client-only shell"
        );
    }

    let no_redirect = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let redirect = no_redirect
        .get(format!("{}/server", fixture.base_url))
        .send()
        .await?;
    ensure!(
        redirect.status() == StatusCode::PERMANENT_REDIRECT,
        "/server did not return 308"
    );
    ensure!(
        redirect
            .headers()
            .get(header::LOCATION)
            .is_some_and(|value| value == "/server/about"),
        "/server redirect target changed"
    );

    let missing = client
        .get(format!(
            "{}/e2e-route-that-does-not-exist",
            fixture.base_url
        ))
        .send()
        .await?;
    ensure!(
        missing.status() == StatusCode::NOT_FOUND,
        "unknown route did not return 404"
    );
    ensure!(
        missing.text().await?.contains("404"),
        "404 response omitted its rendered status"
    );

    let json_response = client
        .get(format!("{}/server/about", fixture.base_url))
        .header(header::ACCEPT, "application/json")
        .send()
        .await?;
    ensure!(
        json_response.status() == StatusCode::OK,
        "JSON negotiation failed"
    );
    ensure!(
        json_response.json::<serde_json::Value>().await?["ok"] == true,
        "JSON page response is not the API document"
    );

    for (page, api) in [
        ("/server/help/mcp", "/api/v1/server/help/mcp"),
        ("/server/privacy", "/api/v1/server/privacy"),
        ("/server/terms", "/api/v1/server/terms"),
        ("/server/dpo", "/api/v1/server/dpo"),
    ] {
        let page_document = client
            .get(format!("{}{page}", fixture.base_url))
            .header(header::ACCEPT, "application/json")
            .send()
            .await?
            .json::<serde_json::Value>()
            .await?;
        let api_document = client
            .get(format!("{}{api}", fixture.base_url))
            .send()
            .await?
            .json::<serde_json::Value>()
            .await?;
        ensure!(
            page_document == api_document,
            "{page} JSON differs from paired API route {api}"
        );
    }

    for accept in ["application/jsonp", "application/json;q=0"] {
        let response = client
            .get(format!("{}/server/about", fixture.base_url))
            .header(header::ACCEPT, accept)
            .send()
            .await?;
        ensure!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .is_some_and(|value| {
                    value
                        .to_str()
                        .is_ok_and(|content_type| content_type.starts_with("text/html"))
                }),
            "{accept} incorrectly selected a JSON representation"
        );
    }

    for route in ["/.well-known/llms.txt", "/llms.txt"] {
        let response = client
            .get(format!("{}{route}", fixture.base_url))
            .send()
            .await?;
        ensure!(
            response.status() == StatusCode::OK,
            "{route} did not return 200"
        );
        ensure!(
            response.headers()[header::CONTENT_TYPE] == "text/plain; charset=utf-8",
            "{route} did not return plain text"
        );
        let body = response.text().await?;
        ensure!(
            body.contains("GET /api/v1/server/healthz"),
            "{route} omitted the public health endpoint"
        );
    }
    let response = client
        .head(format!("{}/.well-known/llms.txt", fixture.base_url))
        .send()
        .await?;
    ensure!(
        response.status() == StatusCode::OK && response.content_length() == Some(0),
        "llms.txt HEAD did not return an empty successful response"
    );
    let response = client
        .get(format!("{}/robots.txt", fixture.base_url))
        .send()
        .await?;
    ensure!(
        response.status() == StatusCode::OK,
        "robots.txt did not return 200"
    );
    let robots = response.text().await?;
    ensure!(
        robots.starts_with("User-agent: *\nAllow: /"),
        "robots.txt is invalid"
    );

    let response = client
        .get(format!("{}/sitemap.xml", fixture.base_url))
        .send()
        .await?;
    ensure!(
        response.status() == StatusCode::OK,
        "sitemap.xml did not return 200"
    );
    let sitemap = response.text().await?;
    ensure!(sitemap.contains("<urlset"), "sitemap.xml is invalid");

    let text_response = client
        .get(format!("{}/server/about", fixture.base_url))
        .header(header::ACCEPT, "text/plain")
        .send()
        .await?;
    ensure!(
        text_response
            .text()
            .await?
            .contains("unified terminal application"),
        "plain-text negotiation omitted page content"
    );

    for asset in [
        "/static/css/common.css",
        "/static/css/components.css",
        "/static/css/public.css",
        "/static/js/app.js",
        "/manifest.webmanifest",
        "/service-worker.js",
    ] {
        let response = client
            .get(format!("{}{asset}", fixture.base_url))
            .send()
            .await?;
        ensure!(
            response.status() == StatusCode::OK,
            "static asset {asset} did not load"
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "on-demand browser E2E; run with tests/e2e.sh"]
async fn tier1_debug_500_requires_operator_token_and_renders_error_page() -> Result<()> {
    let guard = server().await?;
    let fixture = guard.as_ref().context("test server was not initialized")?;
    let client = Client::new();
    let unauthorized = client
        .get(format!("{}/debug/error500", fixture.base_url))
        .send()
        .await?;
    ensure!(
        unauthorized.status() == StatusCode::UNAUTHORIZED,
        "debug error page did not require operator authentication"
    );

    let response = client
        .get(format!("{}/debug/error500", fixture.base_url))
        .bearer_auth(&fixture.operator_token)
        .send()
        .await?;
    ensure!(
        response.status() == StatusCode::INTERNAL_SERVER_ERROR,
        "authenticated debug error route did not return 500"
    );
    let html = response.text().await?;
    ensure!(
        html.contains("/static/css/common.css")
            && html.contains("<h2>500</h2>")
            && html.contains("href=\"/\""),
        "debug error route did not render the themed server error page"
    );
    ensure!(
        !html.contains("panicked at") && !html.contains("stack backtrace"),
        "debug error page exposed an internal stack trace"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "on-demand browser E2E; run with tests/e2e.sh"]
async fn tier2_no_javascript_navigation_and_invalid_login_form() -> Result<()> {
    let guard = server().await?;
    let fixture = guard.as_ref().context("test server was not initialized")?;
    let driver = browser(fixture, false).await?;
    driver.goto(&fixture.browser_url).await?;
    let home = save_page(&driver, &fixture.artifacts, "nojs-home").await?;
    ensure!(
        home.contains("local shells"),
        "home page content was absent without JavaScript"
    );

    driver.find(By::LinkText("Sign in")).await?.click().await?;
    let login = save_page(&driver, &fixture.artifacts, "nojs-login").await?;
    ensure!(
        login.contains("method=\"post\""),
        "login form is not a native POST form"
    );
    ensure!(
        login.contains("name=\"csrf_token\""),
        "login form omitted the CSRF field"
    );
    driver
        .find(By::Id("token"))
        .await?
        .send_keys("sys_00000000000000000000000000000000")
        .await?;
    driver
        .find(By::Css("form[action='/server/auth/login'] button"))
        .await?
        .click()
        .await?;
    let rejected = save_page(&driver, &fixture.artifacts, "nojs-login-rejected").await?;
    ensure!(
        rejected.contains("Check your sign-in details"),
        "invalid credentials did not render the server-side error"
    );
    ensure!(
        !rejected.contains("does not exist"),
        "login error exposed account-existence details"
    );
    driver.quit().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "on-demand browser E2E; run with tests/e2e.sh"]
async fn tier3_javascript_pages_load_assets_and_report_no_console_errors() -> Result<()> {
    let mut guard = server().await?;
    let fixture = guard.as_ref().context("test server was not initialized")?;
    let driver = browser(fixture, true).await?;
    let dev_tools = ChromeDevTools::new(driver.handle.clone());
    dev_tools.execute_cdp("Page.enable").await?;
    dev_tools
        .execute_cdp_with_params(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({"source": BROWSER_DIAGNOSTICS_SCRIPT}),
        )
        .await?;
    let mut console_errors = Vec::new();
    let mut failed_requests = Vec::new();
    for (route, expected) in [
        ("/server/about", "About CASTERM"),
        ("/server/help", "CASTERM help"),
        ("/server/privacy", "CASTERM privacy"),
        ("/server/terms", "CASTERM terms"),
        ("/server/dpo", "CASTERM data protection"),
    ] {
        driver
            .goto(format!("{}{route}", fixture.browser_url))
            .await?;
        let name = format!("js-{}", route.trim_matches('/').replace('/', "-"));
        let html = save_page(&driver, &fixture.artifacts, &name).await?;
        ensure!(
            html.contains(&format!("<title>{expected}</title>")),
            "browser route {route} did not render its title"
        );
        ensure!(
            html.contains("/static/css/common.css"),
            "browser route {route} omitted its stylesheet"
        );
        ensure!(
            html.contains("/static/js/app.js"),
            "browser route {route} omitted its script asset"
        );
        let (page_errors, page_failures) = browser_diagnostics(&driver).await?;
        console_errors.extend(page_errors);
        failed_requests.extend(page_failures);
    }
    ensure!(
        console_errors.is_empty(),
        "browser console errors: {}",
        console_errors.join("\n")
    );
    ensure!(
        failed_requests.is_empty(),
        "browser asset or request failures: {}",
        failed_requests.join("\n")
    );
    driver.quit().await?;
    if let Some(fixture) = guard.as_mut() {
        fixture.stop();
    }
    Ok(())
}
