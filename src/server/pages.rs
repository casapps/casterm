use super::i18n::Locale;
use crate::app::instance_service::{InstanceRecord, InstanceState};
use askama::Template;
use axum::{
    Json,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Response},
};
use rust_embed::Embed;
use serde_json::{Value, json};
use std::sync::OnceLock;
use std::time::Instant;

#[derive(Template)]
#[template(path = "layouts/public.html")]
struct PublicPage<'a> {
    title: &'a str,
    page_title: &'a str,
    page_name: &'a str,
    body_html: &'a str,
    signed_in: bool,
    lang: &'a str,
    direction: &'a str,
    skip_content: &'a str,
    skip_navigation: &'a str,
    primary_navigation: &'a str,
    information: &'a str,
    home: &'a str,
    instances: &'a str,
    login: &'a str,
    about: &'a str,
    privacy: &'a str,
    terms: &'a str,
    help: &'a str,
    api: &'a str,
    close: &'a str,
    confirm: &'a str,
    language_name: &'a str,
}

#[derive(Embed)]
#[folder = "src/server/static/"]
pub struct StaticAssets;

#[derive(Clone)]
pub struct HealthMaintenance {
    pub since: String,
    pub attempts: u32,
    pub last_attempt: Option<String>,
    pub next_attempt: Option<String>,
}

/// Builds the public RFC 9116 security contact file from validated settings.
pub fn security_txt(
    report_url: &str,
    email: &str,
    expires: &str,
    policy_url: Option<&str>,
) -> Response {
    let mut contacts = Vec::new();
    if !report_url.is_empty() {
        contacts.push(format!("Contact: {report_url}"));
    }
    if !email.is_empty() && email != "security@{fqdn}" {
        contacts.push(format!("Contact: mailto:{email}"));
    }
    if contacts.is_empty() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "security contacts are unavailable\n",
        )
            .into_response();
    }
    if let Some(policy_url) = policy_url {
        contacts.push(format!("Policy: {policy_url}"));
    }
    let expires = if expires == "{1year}" {
        security_expiration()
    } else {
        expires.to_owned()
    };
    contacts.push(format!("Expires: {expires}"));
    let mut response = Response::new(axum::body::Body::from(format!("{}\n", contacts.join("\n"))));
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

pub fn llms_txt(
    app_url: &str,
    include_endpoints: bool,
    api_contact: &str,
    security_contact: &str,
    custom_sections: &[super::settings::WebLlmsCustomSection],
) -> Response {
    let api_base = if app_url.is_empty() {
        "/api/v1".to_owned()
    } else {
        format!("{app_url}/api/v1")
    };
    let mut content = format!(
        "# CASTERM\n> {}\n\n## API\nBase URL: {api_base}\nAuthentication: Bearer token for protected instance routes\n",
        env!("CARGO_PKG_DESCRIPTION")
    );
    if include_endpoints {
        content.push_str(
            "\n## Endpoints\n- GET /api/v1/server/about - Product information (no auth)\n- GET /api/v1/server/help - Help information (no auth)\n- GET /api/v1/server/healthz - Health check (no auth)\n- GET /api/v1/instances - List instances (Bearer token required)\n- POST /api/v1/instances - Create an instance (Bearer token required)\n- DELETE /api/v1/instances/{name} - Close an instance (Bearer token required)\n",
        );
    }
    content.push_str(
        "\n## Capabilities\n- Local terminal sessions, SSH, and serial connections\n- Browser server pages and health reporting\n- Authenticated instance management and terminal WebSocket access\n",
    );
    if !api_contact.is_empty() {
        content.push_str(&format!("\n## Contact\nAPI issues: {api_contact}\n"));
    }
    if !security_contact.is_empty() && security_contact != "security@{fqdn}" {
        if !api_contact.is_empty() {
            content.push_str(&format!("Security: {security_contact}\n"));
        } else {
            content.push_str(&format!("\n## Contact\nSecurity: {security_contact}\n"));
        }
    }
    for section in custom_sections {
        content.push_str(&format!(
            "\n## {}\n{}\n",
            section.title,
            section.content.replace('<', "&lt;").replace('>', "&gt;")
        ));
    }
    text_response(content)
}

pub fn robots_txt(allow: &[String], deny: &[String], sitemap_url: Option<&str>) -> Response {
    let mut content = String::from("User-agent: *\n");
    for path in allow {
        content.push_str(&format!("Allow: {path}\n"));
    }
    for path in deny {
        content.push_str(&format!("Disallow: {path}\n"));
    }
    if let Some(sitemap_url) = sitemap_url {
        content.push_str(&format!("Sitemap: {sitemap_url}\n"));
    }
    text_response(content)
}

#[derive(Clone, Debug)]
pub struct SitemapEntry {
    pub location: String,
    pub lastmod: Option<String>,
    pub changefreq: &'static str,
    pub priority: &'static str,
    pub image_urls: Vec<String>,
}

pub fn sitemap_xml(entries: &[SitemapEntry], include_images: bool) -> Response {
    let image_namespace = if include_images {
        " xmlns:image=\"http://www.google.com/schemas/sitemap-image/1.1\""
    } else {
        ""
    };
    let mut content = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\"{image_namespace}>\n"
    );
    for entry in entries {
        content.push_str("  <url>\n");
        content.push_str(&format!("    <loc>{}</loc>\n", escape_xml(&entry.location)));
        if let Some(lastmod) = &entry.lastmod {
            content.push_str(&format!("    <lastmod>{}</lastmod>\n", escape_xml(lastmod)));
        }
        content.push_str(&format!(
            "    <changefreq>{}</changefreq>\n",
            entry.changefreq
        ));
        content.push_str(&format!("    <priority>{}</priority>\n", entry.priority));
        if include_images {
            for image in entry
                .image_urls
                .iter()
                .filter(|image| image.starts_with("https://"))
                .take(1_000)
            {
                content.push_str(&format!(
                    "    <image:image><image:loc>{}</image:loc></image:image>\n",
                    escape_xml(image)
                ));
            }
        }
        content.push_str("  </url>\n");
    }
    content.push_str("</urlset>\n");
    let mut response = Response::new(axum::body::Body::from(content));
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/xml; charset=utf-8"),
    );
    response
}

pub fn sitemap_index(urls: &[String]) -> Response {
    let mut content = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<sitemapindex xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n",
    );
    for url in urls {
        content.push_str(&format!(
            "  <sitemap><loc>{}</loc></sitemap>\n",
            escape_xml(url)
        ));
    }
    content.push_str("</sitemapindex>\n");
    let mut response = Response::new(axum::body::Body::from(content));
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/xml; charset=utf-8"),
    );
    response
}

fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn text_response(content: String) -> Response {
    let mut response = Response::new(axum::body::Body::from(content));
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

pub fn security_expiration() -> String {
    use chrono::{Months, Utc};

    Utc::now()
        .checked_add_months(Months::new(12))
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

pub fn security_overview_page(headers: &HeaderMap, details: &Value) -> Response {
    let report_url = details
        .get("report_url")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let email = details.get("email").and_then(Value::as_str);
    let expires = details
        .get("expires")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let policy_url = details
        .get("policy_url")
        .and_then(Value::as_str)
        .map(|url| format!("<a href=\"{}\">Disclosure policy</a> · ", escape_html(url)))
        .unwrap_or_default();
    let security_txt_url = details
        .get("security_txt_url")
        .and_then(Value::as_str)
        .unwrap_or("/.well-known/security.txt");
    let email_line = email
        .map(|email| {
            format!(
                "<li><a href=\"mailto:{}\">{}</a></li>",
                escape_html(email),
                escape_html(email)
            )
        })
        .unwrap_or_default();
    let body = format!(
        "<section class=\"section-card\"><h2>Report a security issue</h2><p>Send vulnerability reports privately through the project security reporting channel. Include the affected version, steps to reproduce, and the impact you observed.</p><ol><li><a href=\"{}\">GitHub private vulnerability reporting</a></li>{}</ol><p>Security contact expiration: {}</p><p>{}<a href=\"{}\">Machine-readable security.txt</a></p></section>",
        escape_html(report_url),
        email_line,
        escape_html(expires),
        policy_url,
        escape_html(security_txt_url)
    );
    negotiated(
        headers,
        render(
            "CASTERM security",
            "Security reporting",
            "security",
            &body,
            false,
        ),
        details.clone(),
        "Security reporting information is available at the configured project reporting channel.\n",
    )
}

/// Renders the default disclosure policy or an operator-provided policy body.
pub fn security_policy_page(headers: HeaderMap, policy: &str, fqdn: Option<&str>) -> Response {
    let content = security_policy_content(policy, fqdn);
    let body = format!(
        "<section class=\"section-card\"><h2>Disclosure policy</h2><pre class=\"code-block\">{}</pre><p><a href=\"/server/security\">Security reporting information</a></p></section>",
        escape_html(&content)
    );
    negotiated(
        &headers,
        render(
            "CASTERM security policy",
            "Security disclosure policy",
            "security-policy",
            &body,
            false,
        ),
        json!({"title": "Security disclosure policy", "content": content, "format": "markdown"}),
        &content,
    )
}

pub fn security_policy_content(policy: &str, fqdn: Option<&str>) -> String {
    if !policy.is_empty() {
        return policy.to_owned();
    }
    let fqdn = fqdn.unwrap_or("the configured server");
    format!(
        "## Scope\nThe CASTERM application served at {fqdn}, including its API.\n\n## Out of scope\nDenial of service and volumetric testing, social engineering of operators or users, physical attacks, findings in third-party services or dependencies without an exploitable path here, automated scanner output without demonstrated impact, and missing best-practice headers on non-sensitive pages.\n\n## Coordinated disclosure\nPlease report privately through /server/security and allow 90 days from the report to publish. The window ends early once a fix is released and may be extended by agreement.\n\n## Safe harbor\nGood-faith research that follows this policy, avoids privacy violations and service disruption, accesses only what is needed to show an issue and stops when it has done so is authorized, and no legal action will be taken for it.\n\n## Reporting\nSee /server/security for reporting instructions."
    )
}

pub async fn index() -> Response {
    render(
        "CASTERM",
        "Terminal work, in one place",
        "home",
        "<section class=\"section-card\"><h2>Terminal work, connected</h2><p>CASTERM brings local shells, remote connections, and persistent terminal workspaces together.</p><p><a class=\"button\" href=\"/server/about\">About CASTERM</a></p></section><section class=\"section-card\"><h2>Browser access</h2><p>Sign in to continue to your terminal instances.</p><p><a class=\"button\" href=\"/server/auth/login\">Sign in</a></p></section>",
        false,
    )
}

pub async fn about_page(headers: HeaderMap) -> Response {
    let body = about_html();
    negotiated(
        &headers,
        render("About CASTERM", "About CASTERM", "about", &body, false),
        about_data(),
        "CASTERM is a unified terminal application.\n",
    )
}

pub async fn about_api() -> Json<Value> {
    Json(json!({"ok": true, "data": about_data()}))
}

pub async fn help_page(headers: HeaderMap) -> Response {
    let body = help_html();
    negotiated(
        &headers,
        render("CASTERM help", "Help", "help", &body, false),
        help_data(),
        "CASTERM help: local terminals, SSH, serial consoles, and persistent workspaces.\n",
    )
}

pub async fn help_api() -> Json<Value> {
    Json(json!({"ok": true, "data": help_data()}))
}

pub async fn mcp_help_page(headers: HeaderMap) -> Response {
    negotiated(
        &headers,
        render(
            "CASTERM automation help",
            "Automation endpoint availability",
            "help-mcp",
            "<section class=\"section-card\" id=\"overview\"><h2>Availability</h2><p>CASTERM does not expose an MCP endpoint.</p></section><section class=\"section-card\" id=\"limits\"><h2>Limits</h2><p>No remote automation endpoint is enabled.</p></section>",
            false,
        ),
        mcp_help_data(),
        "CASTERM does not expose an MCP endpoint.\n",
    )
}

pub async fn mcp_help_api() -> Json<Value> {
    Json(json!({"ok": true, "data": mcp_help_data()}))
}

fn mcp_help_data() -> Value {
    json!({"enabled": false, "url": null, "aliases": [], "auth": null, "tools": [], "project": null})
}

pub async fn privacy_page(headers: HeaderMap) -> Response {
    negotiated(
        &headers,
        render(
            "CASTERM privacy",
            "Privacy",
            "privacy",
            "<section class=\"section-card\"><h2>Data processed by CASTERM</h2><p>CASTERM keeps terminal sessions, configuration, and connection details on the user's device. Terminal output and coding-agent content are not sent to a remote service during ordinary operation.</p></section><section class=\"section-card\"><h2>Browser access</h2><p>When browser access is enabled, the server processes authentication and session traffic to connect the signed-in system user to that user's instances.</p></section>",
            false,
        ),
        privacy_data(),
        "CASTERM keeps terminal sessions and configuration on the user's device.\n",
    )
}

pub async fn privacy_api() -> Json<Value> {
    Json(json!({"ok": true, "data": privacy_data()}))
}

fn privacy_data() -> Value {
    json!({"title": "Privacy", "content": "CASTERM keeps terminal sessions and configuration on the user's device. Browser access processes authentication and session traffic.", "format": "markdown"})
}

pub async fn terms_page(headers: HeaderMap) -> Response {
    negotiated(
        &headers,
        render(
            "CASTERM terms",
            "Terms of service",
            "terms",
            "<section class=\"section-card\"><h2>Use of this software</h2><p>CASTERM is free software. You are responsible for commands run in your terminal sessions and for configuring any remote connections.</p></section>",
            false,
        ),
        terms_data(),
        "CASTERM is free software. You are responsible for commands run in your terminal sessions.\n",
    )
}

pub async fn terms_api() -> Json<Value> {
    Json(json!({"ok": true, "data": terms_data()}))
}

fn terms_data() -> Value {
    json!({"title": "Terms of service", "content": "CASTERM is free software. You are responsible for commands run in your terminal sessions and for configuring remote connections.", "format": "markdown"})
}

pub async fn dpo_page(headers: HeaderMap) -> Response {
    negotiated(
        &headers,
        render(
            "CASTERM data protection",
            "Data protection contact",
            "dpo",
            "<section class=\"section-card\"><h2>Contact</h2><p>CASTERM does not define a separate data-protection officer contact. For project security reports, use the project's GitHub security reporting page.</p></section>",
            false,
        ),
        dpo_data(),
        "CASTERM does not define a separate data-protection officer contact.\n",
    )
}

pub async fn dpo_api() -> Json<Value> {
    Json(json!({"ok": true, "data": dpo_data()}))
}

fn dpo_data() -> Value {
    json!({"name": null, "email": null, "privacy_url": "/server/privacy"})
}

pub async fn health_page(
    headers: HeaderMap,
    token_valid: bool,
    maintenance: Option<HealthMaintenance>,
    locale: Locale,
) -> Response {
    let data = health_data(token_valid, maintenance.clone(), locale);
    let detail = escape_html(&data.to_string());
    let database_label = if maintenance.is_some() {
        locale.text("health.unavailable")
    } else {
        locale.text("health.healthy")
    };
    let database_class = if maintenance.is_some() {
        "status-unavailable"
    } else {
        "status-ok"
    };
    let body = format!(
        "<section class=\"section-card\"><h2>{component_status}</h2><dl class=\"info-list\"><div><dt>{application}</dt><dd><span class=\"status-ok\">{healthy}</span></dd></div><div><dt>{database}</dt><dd><span class=\"{database_class}\">{database_label}</span></dd></div></dl></section><section class=\"section-card\"><h2>{server_status}</h2><pre class=\"code-block\">{detail}</pre><p><a href=\"/server/healthz\">{refresh}</a></p></section>",
        component_status = locale.text("health.component_status"),
        application = locale.text("health.application"),
        healthy = locale.text("health.healthy"),
        database = locale.text("health.database"),
        server_status = locale.text("health.server_status"),
        refresh = locale.text("health.refresh"),
    );
    let text = format!(
        "{}\n",
        if maintenance.is_some() {
            locale.text("health.maintenance")
        } else {
            locale.text("health.healthy")
        }
    );
    let html = render_locale(
        locale,
        "CASTERM health",
        locale.text("health.title"),
        "health",
        &body,
        false,
    );
    let mut response = if headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|accept| accepts_explicit(accept, "application/json"))
    {
        Json(data).into_response()
    } else {
        negotiated(&headers, html, data, &text)
    };
    if maintenance.is_some() {
        set_maintenance_headers(&mut response);
    }
    response
}

pub async fn health_api(
    token_valid: bool,
    maintenance: Option<HealthMaintenance>,
    locale: Locale,
) -> Response {
    let data = health_data(token_valid, maintenance.clone(), locale);
    let mut response = Json(data).into_response();
    if maintenance.is_some() {
        set_maintenance_headers(&mut response);
    }
    response
}

pub fn health_text(
    token_valid: bool,
    maintenance: Option<HealthMaintenance>,
    locale: Locale,
) -> Response {
    let value = health_data(token_valid, maintenance, locale);
    let mut lines = Vec::new();
    flatten_health("", &value, &mut lines);
    (
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        format!("{}\n", lines.join("\n")),
    )
        .into_response()
}

fn flatten_health(prefix: &str, value: &Value, lines: &mut Vec<String>) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                flatten_health(&path, value, lines);
            }
        }
        Value::Array(values) => {
            let values = values
                .iter()
                .map(text_scalar)
                .collect::<Vec<_>>()
                .join(", ");
            lines.push(format!("{prefix}: {values}"));
        }
        _ => lines.push(format!("{prefix}: {}", text_scalar(value))),
    }
}

fn text_scalar(value: &Value) -> String {
    match value {
        Value::String(value) => value.clone(),
        Value::Null => "null".to_owned(),
        _ => value.to_string(),
    }
}

pub async fn api_discovery() -> Json<Value> {
    Json(json!({
        "ok": true,
        "data": {
            "name": env!("CARGO_PKG_NAME"),
            "version": env!("CARGO_PKG_VERSION"),
            "api": "/api/v1",
            "urls": []
        }
    }))
}

pub async fn instances_page(
    records: Vec<InstanceRecord>,
    csrf: Option<String>,
    headers: HeaderMap,
) -> Response {
    let csrf = csrf.unwrap_or_default();
    let csrf = escape_html(&csrf);
    let instance_list = if records.is_empty() {
        "<p>No running instances are currently registered for this user.</p>".to_owned()
    } else {
        let rows = records
            .iter()
            .map(|record| {
                let state = match record.state {
                    InstanceState::Live => "Live",
                    InstanceState::Unconfirmed => "Unconfirmed",
                    InstanceState::Gone => "Gone",
                };
                let surface = match record.surface {
                    crate::app::instance_service::InstanceSurface::Gui => "GUI",
                    crate::app::instance_service::InstanceSurface::Tui => "TUI",
                    crate::app::instance_service::InstanceSurface::Cli => "CLI",
                    crate::app::instance_service::InstanceSurface::Headless => "Headless",
                };
                format!(
                    "<li><a href=\"/terminal/{}\">{}</a><span>{} · {}</span><form action=\"/instances/{}/close\" method=\"post\"><input type=\"hidden\" name=\"csrf_token\" value=\"{}\"><button class=\"button-secondary\" type=\"submit\">Close</button></form></li>",
                    escape_html(&record.name),
                    escape_html(&record.title),
                    surface,
                    state,
                    escape_html(&record.name),
                    csrf
                )
            })
            .collect::<Vec<_>>()
            .join("");
        format!("<ul class=\"instance-list\">{rows}</ul>")
    };
    let body = format!(
        "<section class=\"section-card\"><h2>Your instances</h2>{instance_list}<form action=\"/instances\" method=\"post\"><input type=\"hidden\" name=\"csrf_token\" value=\"{csrf}\"><label for=\"instance-name\">Instance name</label><input id=\"instance-name\" name=\"name\" maxlength=\"64\" pattern=\"[A-Za-z0-9._-]+\"><button class=\"button\" type=\"submit\">New instance</button></form></section><section class=\"section-card\"><h2>Account</h2><form action=\"/server/auth/logout\" method=\"post\"><input type=\"hidden\" name=\"csrf_token\" value=\"{csrf}\"><button class=\"button button-secondary\" type=\"submit\">Sign out</button></form></section>"
    );
    negotiated(
        &headers,
        render("Your instances", "Your instances", "instances", &body, true),
        json!({"instances":records}),
        "Your instances.\n",
    )
}

pub fn terminal_page(instance: &str, headers: &HeaderMap) -> Response {
    if accepts_explicit(
        headers
            .get(header::ACCEPT)
            .and_then(|value| value.to_str().ok())
            .unwrap_or(""),
        "application/json",
    ) {
        return not_acceptable();
    }
    let name = escape_html(instance);
    let body = format!(
        "<section class=\"terminal-panel section-card\" data-instance=\"{name}\"><div class=\"terminal-toolbar\"><span>Instance: <strong>{name}</strong></span><a href=\"/instances\">All instances</a><span class=\"connection-status\" role=\"status\">Connecting…</span></div><pre class=\"terminal-output\" role=\"log\" aria-label=\"Terminal output\" aria-live=\"off\"></pre><label for=\"terminal-input\">Terminal input</label><textarea id=\"terminal-input\" class=\"terminal-input\" rows=\"2\" autocomplete=\"off\" autocapitalize=\"off\" spellcheck=\"false\" disabled></textarea><p class=\"terminal-help\">Press Enter to send a line. Shift+Enter inserts a line break.</p></section>"
    );
    render("CASTERM terminal", "Terminal", "terminal", &body, true)
}

pub fn login_page(csrf_token: &str) -> Response {
    let csrf = escape_html(csrf_token);
    let body = format!(
        "<section class=\"section-card\"><h2>Sign in to browser access</h2><p>Enter your per-user token. The token is sent only in this form and is never placed in the page URL.</p><form action=\"/server/auth/login\" method=\"post\"><input type=\"hidden\" name=\"csrf_token\" value=\"{csrf}\"><label for=\"token\">System-user token</label><input id=\"token\" name=\"token\" type=\"password\" autocomplete=\"current-password\" required><button class=\"button\" type=\"submit\">Sign in</button></form></section>"
    );
    render("Sign in", "Sign in", "login", &body, false)
}

pub fn login_error(message: &str) -> Response {
    let message = escape_html(message);
    render(
        "Sign in failed",
        "Sign in failed",
        "login",
        &format!(
            "<section class=\"section-card\"><h2>Check your sign-in details</h2><p>{message}</p><p><a href=\"/server/auth/login\">Return to sign in</a></p></section>"
        ),
        false,
    )
}

pub fn static_asset(path: &str, content_type: &'static str) -> Response {
    let Some(content) = StaticAssets::get(path) else {
        return (StatusCode::NOT_FOUND, "Static asset not found").into_response();
    };
    let mut response = Response::new(content.data.into_owned().into());
    *response.status_mut() = StatusCode::OK;
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=86400, immutable"),
    );
    response
}

pub async fn not_found() -> Response {
    error_page(
        StatusCode::NOT_FOUND,
        "404",
        "This page is unavailable. The address may be incorrect, or the page may have moved.",
    )
}

pub fn health_data(
    token_valid: bool,
    maintenance: Option<HealthMaintenance>,
    locale: Locale,
) -> Value {
    static STARTED: OnceLock<Instant> = OnceLock::new();
    let started = STARTED.get_or_init(Instant::now);
    let uptime_seconds = started.elapsed().as_secs();
    let timestamp = rfc3339_now();
    let status = if maintenance.is_some() {
        "maintenance"
    } else if token_valid {
        "healthy"
    } else {
        "degraded"
    };
    let mut value = json!({
        "project": {
            "name": "CASTERM",
            "tagline": "Terminal work, in one place",
            "description": "A unified terminal application for local and remote workspaces."
        },
        "status": status,
        "version": env!("CARGO_PKG_VERSION"),
        "rust_version": option_env!("RUSTC_VERSION").unwrap_or("unknown"),
        "build": {"commit": option_env!("VERGEN_GIT_SHA_SHORT").unwrap_or("unknown"), "date": timestamp},
        "uptime": compact_uptime(uptime_seconds),
        "mode": if cfg!(debug_assertions) { "development" } else { "production" },
        "timestamp": timestamp,
        "features": {"browser_terminal": false},
        "checks": {
            "application": "ok",
            "database": if maintenance.is_some() { "error" } else { "ok" },
            "cache": "ok",
            "disk": "ok",
            "scheduler": "ok"
        },
        "stats": {"requests_total": 0, "requests_24h": 0, "active_connections": 1}
    });
    if let Some(maintenance) = maintenance {
        value["maintenance"] = json!({
            "reason": "database_connection",
            "message": locale.text("health.maintenance"),
            "since": maintenance.since,
            "self_healing": {
                "enabled": true,
                "exhausted": false,
                "attempts": maintenance.attempts,
                "last_attempt": maintenance.last_attempt,
                "next_attempt": maintenance.next_attempt
            }
        });
    } else if !token_valid {
        value["degraded_reasons"] = json!(["server_token_invalid"]);
    }
    value
}

fn compact_uptime(seconds: u64) -> String {
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let days = seconds / 86_400;
    let hours = seconds % 86_400 / 3_600;
    let minutes = seconds % 3_600 / 60;
    let mut parts = Vec::with_capacity(3);
    if days > 0 {
        parts.push(format!("{days}d"));
    }
    if hours > 0 {
        parts.push(format!("{hours}h"));
    }
    if minutes > 0 {
        parts.push(format!("{minutes}m"));
    }
    parts.join(" ")
}

fn rfc3339_now() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let days = (seconds / 86_400) as i64;
    let day_seconds = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        day_seconds / 3_600,
        day_seconds % 3_600 / 60,
        day_seconds % 60
    )
}

fn civil_from_days(days_since_epoch: i64) -> (i64, i64, i64) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    (year, month, day)
}

fn set_maintenance_headers(response: &mut Response) {
    *response.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("30"));
    response
        .headers_mut()
        .insert("x-maintenance-mode", HeaderValue::from_static("true"));
    response.headers_mut().insert(
        "x-maintenance-reason",
        HeaderValue::from_static("database_connection"),
    );
}

fn render(
    title: &str,
    page_title: &str,
    page_name: &str,
    body_html: &str,
    signed_in: bool,
) -> Response {
    render_locale(
        Locale::ENGLISH,
        title,
        page_title,
        page_name,
        body_html,
        signed_in,
    )
}

fn render_locale(
    locale: Locale,
    title: &str,
    page_title: &str,
    page_name: &str,
    body_html: &str,
    signed_in: bool,
) -> Response {
    let page = PublicPage {
        title,
        page_title,
        page_name,
        body_html,
        signed_in,
        lang: locale.code,
        direction: locale.direction,
        skip_content: locale.text("nav.skip_content"),
        skip_navigation: locale.text("nav.skip_navigation"),
        primary_navigation: locale.text("nav.primary"),
        information: locale.text("nav.information"),
        home: locale.text("nav.home"),
        instances: locale.text("nav.instances"),
        login: locale.text("nav.login"),
        about: locale.text("nav.about"),
        privacy: locale.text("nav.privacy"),
        terms: locale.text("nav.terms"),
        help: locale.text("nav.help"),
        api: locale.text("nav.api"),
        close: locale.text("nav.close"),
        confirm: locale.text("nav.confirm"),
        language_name: locale.native_name,
    };
    match page.render() {
        Ok(html) => Html(html).into_response(),
        Err(_) => render_failure(),
    }
}

pub fn error_page(status: StatusCode, code: &str, message: &str) -> Response {
    error_page_localized(status, code, message, Locale::ENGLISH)
}

pub fn error_page_localized(
    status: StatusCode,
    code: &str,
    message: &str,
    locale: Locale,
) -> Response {
    let code = escape_html(code);
    let message = escape_html(message);
    let home = locale.text("error.home");
    let body = format!(
        "<section class=\"section-card\"><h2>{code}</h2><p>{message}</p><p><a class=\"button\" href=\"/\">{home}</a></p></section>"
    );
    let mut response = render_locale(
        locale,
        "CASTERM error",
        locale.text("error.title"),
        "error",
        &body,
        false,
    );
    *response.status_mut() = status;
    response
}

fn render_failure() -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>500 Internal Server Error</title></head><body><main><h1>500 Internal Server Error</h1><p><a href=\"/\">Home</a></p></main></body></html>",
    )
        .into_response()
}

fn about_html() -> String {
    "<section class=\"section-card\"><h2>Terminal work, connected</h2><p>CASTERM is a unified terminal application for local shells, remote connections, serial consoles, and persistent multi-pane sessions. It combines graphical, terminal, command-line, and browser surfaces with built-in terminal tools and coding-agent workflows.</p></section><section class=\"section-card\"><h2>Built for your workflow</h2><ul><li>Manage persistent sessions, workspaces, windows, and panes.</li><li>Connect local shells, SSH hosts, and serial consoles.</li><li>Use a graphical interface, terminal interface, command line, or authenticated browser.</li><li>Keep session data and agent workflows under local user control.</li></ul></section>".to_owned()
}

fn about_data() -> Value {
    json!({"title": "CASTERM", "content": "CASTERM is a unified terminal application for local shells, remote connections, serial consoles, and persistent multi-pane sessions. It combines graphical, terminal, command-line, and browser surfaces with built-in terminal tools and coding-agent workflows.", "format": "markdown"})
}

fn help_html() -> String {
    "<section class=\"section-card\"><h2>Get started</h2><p>Open CASTERM in a graphical desktop, terminal, or command line. Create a workspace for a project, then add panes for local shells, SSH connections, or serial consoles.</p></section><section class=\"section-card\"><h2>Terminal workflows</h2><ul><li>Split panes and switch focus with the keyboard or pointer.</li><li>Use tabs and workspaces to keep related terminal tasks together.</li><li>Save layouts so your sessions can be restored later.</li></ul></section><section class=\"section-card\"><h2>Browser access</h2><p>Start the server persona on the local machine and sign in with a per-user token. Browser access is local by default; configure TLS before allowing remote access.</p></section><section class=\"section-card\"><h2>Useful pages</h2><ul><li><a href=\"/server/help/mcp\">Automation endpoint availability</a></li><li><a href=\"/server/privacy\">Privacy</a></li><li><a href=\"/server/healthz\">Server health</a></li></ul></section>".to_owned()
}

fn help_data() -> Value {
    json!({"title": "CASTERM help", "content": "Create a workspace for a project, then add panes for local shells, SSH connections, or serial consoles. Use tabs and workspaces for related tasks and save layouts for later.", "format": "markdown", "pages": [{"title": "MCP access", "path": "/server/help/mcp"}]})
}

fn negotiated(headers: &HeaderMap, html: Response, data: Value, text: &str) -> Response {
    let accept = headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    if accepts_explicit(accept, "application/json") {
        return Json(json!({"ok": true, "data": data})).into_response();
    }
    if accepts_explicit(accept, "text/plain") {
        return (
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            text.to_owned(),
        )
            .into_response();
    }
    html
}

fn accepts_explicit(accept: &str, media: &str) -> bool {
    accept.split(',').any(|part| {
        let mut pieces = part.split(';');
        if !pieces
            .next()
            .unwrap_or("")
            .trim()
            .eq_ignore_ascii_case(media)
        {
            return false;
        }
        pieces.all(|parameter| match parameter.split_once('=') {
            Some((key, value)) if key.trim().eq_ignore_ascii_case("q") => value
                .trim()
                .parse::<f32>()
                .is_ok_and(|quality| quality > 0.0),
            _ => true,
        })
    })
}

fn not_acceptable() -> Response {
    (
        StatusCode::NOT_ACCEPTABLE,
        Json(json!({
            "ok": false,
            "error": "NOT_ACCEPTABLE",
            "message": "No representation matches the Accept header"
        })),
    )
        .into_response()
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;

    fn accept_headers(value: &'static str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(header::ACCEPT, HeaderValue::from_static(value));
        headers
    }

    #[tokio::test]
    async fn security_txt_is_valid_plain_text_and_never_uses_request_host() {
        let response = security_txt(
            "https://github.com/casapps/casterm/security/advisories/new",
            "security@example.com",
            "{1year}",
            Some("https://example.com/server/security/policy"),
        );
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/plain; charset=utf-8"
        );
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("security.txt response body");
        let body = String::from_utf8(body.to_vec()).expect("security.txt UTF-8");
        assert!(
            body.starts_with(
                "Contact: https://github.com/casapps/casterm/security/advisories/new\n"
            )
        );
        assert!(body.contains("Contact: mailto:security@example.com\n"));
        assert!(body.contains("Expires: "));
        assert!(body.contains("Policy: https://example.com/server/security/policy\n"));
        assert!(!body.contains("localhost"));
    }

    #[test]
    fn security_txt_returns_unavailable_when_no_contact_exists() {
        assert_eq!(
            security_txt("", "security@{fqdn}", "{1year}", None).status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }

    #[tokio::test]
    async fn paired_pages_return_their_api_document_for_explicit_json() {
        let response = privacy_page(accept_headers("application/json; q=0.8")).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("privacy response body");
        assert_eq!(
            serde_json::from_slice::<Value>(&body).expect("privacy JSON"),
            serde_json::json!({"ok": true, "data": privacy_data()})
        );

        let response = mcp_help_page(accept_headers("application/json")).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("MCP help response body");
        assert_eq!(
            serde_json::from_slice::<Value>(&body).expect("MCP help JSON"),
            serde_json::json!({"ok": true, "data": mcp_help_data()})
        );
    }

    #[tokio::test]
    async fn health_page_returns_bare_health_json_for_explicit_json() {
        let response = health_page(
            accept_headers("application/json"),
            true,
            None,
            Locale::ENGLISH,
        )
        .await;
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("health response body");
        let value: Value = serde_json::from_slice(&body).expect("health JSON");
        assert_eq!(value["status"], "healthy");
        assert!(value.get("ok").is_none());
        assert!(value.get("data").is_none());
    }

    #[test]
    fn explicit_accept_ignores_substrings_and_zero_quality() {
        assert!(!accepts_explicit("application/jsonp", "application/json"));
        assert!(!accepts_explicit(
            "application/json;q=0",
            "application/json"
        ));
        assert!(accepts_explicit(
            "text/plain; charset=utf-8; q=0.5",
            "text/plain"
        ));
    }

    #[test]
    fn terminal_page_rejects_json_without_an_api_pair() {
        let response = terminal_page("build", &accept_headers("application/json"));
        assert_eq!(response.status(), StatusCode::NOT_ACCEPTABLE);
    }

    #[tokio::test]
    async fn public_pages_negotiate_html_json_text_and_default_representations() {
        for accept in ["application/json; q=0.8", "text/plain", "text/html"] {
            let headers = accept_headers(accept);
            let responses = vec![
                about_page(headers.clone()).await,
                help_page(headers.clone()).await,
                mcp_help_page(headers.clone()).await,
                privacy_page(headers.clone()).await,
                terms_page(headers.clone()).await,
                dpo_page(headers).await,
            ];
            for response in responses {
                assert_eq!(response.status(), StatusCode::OK);
                match accept {
                    "application/json; q=0.8" => {
                        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
                        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
                        assert!(serde_json::from_slice::<Value>(&body).is_ok());
                    }
                    "text/plain" => assert_eq!(
                        response.headers()[header::CONTENT_TYPE],
                        "text/plain; charset=utf-8"
                    ),
                    _ => assert!(
                        response.headers()[header::CONTENT_TYPE]
                            .to_str()
                            .unwrap()
                            .starts_with("text/html")
                    ),
                }
            }
        }

        assert_eq!(about_api().await.0["data"]["title"], "CASTERM");
        assert_eq!(help_api().await.0["data"]["title"], "CASTERM help");
        assert_eq!(mcp_help_api().await.0["data"]["enabled"], false);
        assert_eq!(privacy_api().await.0["data"]["title"], "Privacy");
        assert_eq!(terms_api().await.0["data"]["title"], "Terms of service");
        assert_eq!(dpo_api().await.0["data"]["privacy_url"], "/server/privacy");
    }

    #[tokio::test]
    async fn public_and_auth_pages_render_escaped_content_and_status() {
        let response = index().await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let html = String::from_utf8(body.to_vec()).unwrap();
        assert!(html.contains("Terminal work, connected"));

        let response = login_page("<csrf&token>");
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let html = String::from_utf8(body.to_vec()).unwrap();
        assert!(html.contains("&lt;csrf&amp;token&gt;"));

        let response = login_error("wrong <token>");
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let html = String::from_utf8(body.to_vec()).unwrap();
        assert!(html.contains("wrong &lt;token&gt;"));

        let response = error_page(
            StatusCode::UNPROCESSABLE_ENTITY,
            "422 <invalid>",
            "bad & unsafe",
        );
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let html = String::from_utf8(body.to_vec()).unwrap();
        assert!(html.contains("422 &lt;invalid&gt;"));
        assert!(html.contains("bad &amp; unsafe"));

        let response = not_found().await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn instances_page_handles_empty_and_populated_records_safely() {
        let response = instances_page(Vec::new(), None, HeaderMap::new()).await;
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let html = String::from_utf8(body.to_vec()).unwrap();
        assert!(html.contains("No running instances"));
        assert!(html.contains("name=\"csrf_token\" value=\"\""));

        let record = InstanceRecord {
            name: "build<one>".into(),
            surface: crate::app::instance_service::InstanceSurface::Tui,
            title: "Build & test".into(),
            pid: 9,
            started_at: "2026-12-27T12:00:00Z".into(),
            boot_id: "boot".into(),
            version: "1.0.0".into(),
            protocol: 1,
            state: InstanceState::Live,
        };
        let response =
            instances_page(vec![record], Some("csrf<token>".into()), HeaderMap::new()).await;
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let html = String::from_utf8(body.to_vec()).unwrap();
        assert!(html.contains("build&lt;one&gt;"));
        assert!(html.contains("Build &amp; test"));
        assert!(html.contains("TUI · Live"));
        assert!(html.contains("csrf&lt;token&gt;"));

        let response = instances_page(
            Vec::new(),
            Some("csrf".into()),
            accept_headers("application/json"),
        )
        .await;
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({"ok": true, "data": {"instances": []}})
        );
    }

    #[tokio::test]
    async fn health_endpoints_cover_degraded_maintenance_and_text_shapes() {
        let degraded = health_data(false, None, Locale::ENGLISH);
        assert_eq!(degraded["status"], "degraded");
        assert_eq!(degraded["degraded_reasons"][0], "server_token_invalid");
        assert!(degraded["uptime"].is_string());

        let maintenance = Some(HealthMaintenance {
            since: "2026-12-27T12:00:00Z".into(),
            attempts: 3,
            last_attempt: Some("2026-12-27T12:01:00Z".into()),
            next_attempt: Some("2026-12-27T12:02:00Z".into()),
        });
        let response = health_page(
            HeaderMap::new(),
            false,
            maintenance.clone(),
            Locale::ENGLISH,
        )
        .await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()[header::RETRY_AFTER], "30");
        assert_eq!(response.headers()["x-maintenance-mode"], "true");
        assert_eq!(
            response.headers()["x-maintenance-reason"],
            "database_connection"
        );

        let response = health_page(
            accept_headers("application/json"),
            false,
            maintenance.clone(),
            Locale::ENGLISH,
        )
        .await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap()["maintenance"]["reason"],
            "database_connection"
        );

        let response = health_api(false, maintenance.clone(), Locale::ENGLISH).await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let response = health_text(false, maintenance, Locale::ENGLISH);
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            response.headers()[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with("text/plain")
        );
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(text.contains("maintenance.reason: database_connection"));
        assert!(text.contains("maintenance.self_healing.attempts: 3"));
        assert!(text.contains("maintenance.self_healing.enabled: true"));
        assert!(text.contains("maintenance.self_healing.last_attempt: 2026-12-27T12:01:00Z"));
        assert!(text.contains("stats.active_connections: 1"));
        assert!(text.contains("features.browser_terminal: false"));
    }

    #[tokio::test]
    async fn discovery_terminal_and_static_assets_return_declared_media_and_cache_policy() {
        let discovery = api_discovery().await.0;
        assert_eq!(discovery["data"]["api"], "/api/v1");
        assert_eq!(discovery["data"]["name"], env!("CARGO_PKG_NAME"));

        let response = terminal_page("<instance>", &HeaderMap::new());
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let html = String::from_utf8(body.to_vec()).unwrap();
        assert!(html.contains("data-instance=\"&lt;instance&gt;\""));

        let path = StaticAssets::iter()
            .next()
            .expect("embedded asset")
            .to_string();
        let response = static_asset(&path, "application/octet-stream");
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/octet-stream"
        );
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "public, max-age=86400, immutable"
        );
        assert_eq!(
            static_asset("missing.file", "text/plain").status(),
            StatusCode::NOT_FOUND
        );
    }

    #[test]
    fn health_formatters_cover_calendar_and_uptime_boundaries() {
        assert_eq!(compact_uptime(0), "0s");
        assert_eq!(compact_uptime(59), "59s");
        assert_eq!(compact_uptime(60), "1m");
        assert_eq!(compact_uptime(3_600), "1h");
        assert_eq!(compact_uptime(86_400), "1d");
        assert_eq!(compact_uptime(90_061), "1d 1h 1m");
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        assert!(rfc3339_now().ends_with('Z'));
        assert_eq!(escape_html("<&>\"'"), "&lt;&amp;&gt;&quot;&#39;");
    }
}
