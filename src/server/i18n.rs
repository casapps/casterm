use axum::http::{HeaderMap, header};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Locale {
    pub code: &'static str,
    pub direction: &'static str,
    pub native_name: &'static str,
}

pub const LANGUAGES: [Locale; 6] = [
    Locale {
        code: "en",
        direction: "ltr",
        native_name: "English",
    },
    Locale {
        code: "es",
        direction: "ltr",
        native_name: "Español",
    },
    Locale {
        code: "fr",
        direction: "ltr",
        native_name: "Français",
    },
    Locale {
        code: "ar",
        direction: "rtl",
        native_name: "العربية",
    },
    Locale {
        code: "de",
        direction: "ltr",
        native_name: "Deutsch",
    },
    Locale {
        code: "it",
        direction: "ltr",
        native_name: "Italiano",
    },
];

impl Locale {
    pub const ENGLISH: Self = LANGUAGES[0];

    pub fn find(code: &str) -> Option<Self> {
        LANGUAGES
            .iter()
            .copied()
            .find(|locale| locale.code.eq_ignore_ascii_case(code))
    }

    pub fn text(self, key: &str) -> &'static str {
        match (self.code, key) {
            ("es", "nav.skip_content") => "Saltar al contenido principal",
            ("es", "nav.skip_navigation") => "Saltar a la navegación",
            ("es", "nav.primary") => "Navegación principal",
            ("es", "nav.information") => "Información",
            ("es", "nav.home") => "Inicio",
            ("es", "nav.instances") => "Instancias",
            ("es", "nav.login") => "Iniciar sesión",
            ("es", "nav.about") => "Acerca de",
            ("es", "nav.privacy") => "Privacidad",
            ("es", "nav.terms") => "Términos",
            ("es", "nav.help") => "Ayuda",
            ("es", "nav.api") => "API",
            ("es", "nav.close") => "Cerrar",
            ("es", "nav.confirm") => "Confirmar acción",
            ("es", "health.title") => "Estado del sistema",
            ("es", "health.component_status") => "Estado de componentes",
            ("es", "health.application") => "Aplicación",
            ("es", "health.database") => "Base de datos",
            ("es", "health.healthy") => "Saludable",
            ("es", "health.unavailable") => "No disponible",
            ("es", "health.server_status") => "Estado del servidor",
            ("es", "health.refresh") => "Actualizar",
            ("es", "health.maintenance") => "El servicio está en mantenimiento.",
            ("es", "error.home") => "Volver al inicio",
            ("es", "error.title") => "La solicitud no se pudo completar",
            ("fr", "nav.skip_content") => "Aller au contenu principal",
            ("fr", "nav.skip_navigation") => "Aller à la navigation",
            ("fr", "nav.primary") => "Navigation principale",
            ("fr", "nav.information") => "Informations",
            ("fr", "nav.home") => "Accueil",
            ("fr", "nav.instances") => "Instances",
            ("fr", "nav.login") => "Connexion",
            ("fr", "nav.about") => "À propos",
            ("fr", "nav.privacy") => "Confidentialité",
            ("fr", "nav.terms") => "Conditions",
            ("fr", "nav.help") => "Aide",
            ("fr", "nav.api") => "API",
            ("fr", "nav.close") => "Fermer",
            ("fr", "nav.confirm") => "Confirmer l’action",
            ("fr", "health.title") => "État du système",
            ("fr", "health.component_status") => "État des composants",
            ("fr", "health.application") => "Application",
            ("fr", "health.database") => "Base de données",
            ("fr", "health.healthy") => "Opérationnel",
            ("fr", "health.unavailable") => "Indisponible",
            ("fr", "health.server_status") => "État du serveur",
            ("fr", "health.refresh") => "Actualiser",
            ("fr", "health.maintenance") => "Le service est en maintenance.",
            ("fr", "error.home") => "Retour à l’accueil",
            ("fr", "error.title") => "La demande n’a pas abouti",
            ("ar", "nav.skip_content") => "انتقل إلى المحتوى الرئيسي",
            ("ar", "nav.skip_navigation") => "انتقل إلى التنقل",
            ("ar", "nav.primary") => "التنقل الرئيسي",
            ("ar", "nav.information") => "معلومات",
            ("ar", "nav.home") => "الرئيسية",
            ("ar", "nav.instances") => "المثيلات",
            ("ar", "nav.login") => "تسجيل الدخول",
            ("ar", "nav.about") => "حول",
            ("ar", "nav.privacy") => "الخصوصية",
            ("ar", "nav.terms") => "الشروط",
            ("ar", "nav.help") => "المساعدة",
            ("ar", "nav.api") => "واجهة البرمجة",
            ("ar", "nav.close") => "إغلاق",
            ("ar", "nav.confirm") => "تأكيد الإجراء",
            ("ar", "health.title") => "حالة النظام",
            ("ar", "health.component_status") => "حالة المكونات",
            ("ar", "health.application") => "التطبيق",
            ("ar", "health.database") => "قاعدة البيانات",
            ("ar", "health.healthy") => "سليم",
            ("ar", "health.unavailable") => "غير متاح",
            ("ar", "health.server_status") => "حالة الخادم",
            ("ar", "health.refresh") => "تحديث",
            ("ar", "health.maintenance") => "الخدمة قيد الصيانة.",
            ("ar", "error.home") => "العودة إلى الرئيسية",
            ("ar", "error.title") => "تعذر إكمال الطلب",
            ("de", "nav.skip_content") => "Zum Hauptinhalt springen",
            ("de", "nav.skip_navigation") => "Zur Navigation springen",
            ("de", "nav.primary") => "Hauptnavigation",
            ("de", "nav.information") => "Informationen",
            ("de", "nav.home") => "Startseite",
            ("de", "nav.instances") => "Instanzen",
            ("de", "nav.login") => "Anmelden",
            ("de", "nav.about") => "Über CASTERM",
            ("de", "nav.privacy") => "Datenschutz",
            ("de", "nav.terms") => "Nutzungsbedingungen",
            ("de", "nav.help") => "Hilfe",
            ("de", "nav.api") => "API",
            ("de", "nav.close") => "Schließen",
            ("de", "nav.confirm") => "Aktion bestätigen",
            ("de", "health.title") => "Systemstatus",
            ("de", "health.component_status") => "Komponentenstatus",
            ("de", "health.application") => "Anwendung",
            ("de", "health.database") => "Datenbank",
            ("de", "health.healthy") => "Verfügbar",
            ("de", "health.unavailable") => "Nicht verfügbar",
            ("de", "health.server_status") => "Serverstatus",
            ("de", "health.refresh") => "Aktualisieren",
            ("de", "health.maintenance") => "Der Dienst befindet sich im Wartungsmodus.",
            ("de", "error.home") => "Zur Startseite",
            ("de", "error.title") => "Die Anfrage konnte nicht abgeschlossen werden",
            ("it", "nav.skip_content") => "Vai al contenuto principale",
            ("it", "nav.skip_navigation") => "Vai alla navigazione",
            ("it", "nav.primary") => "Navigazione principale",
            ("it", "nav.information") => "Informazioni",
            ("it", "nav.home") => "Home",
            ("it", "nav.instances") => "Istanze",
            ("it", "nav.login") => "Accedi",
            ("it", "nav.about") => "Informazioni",
            ("it", "nav.privacy") => "Privacy",
            ("it", "nav.terms") => "Termini",
            ("it", "nav.help") => "Aiuto",
            ("it", "nav.api") => "API",
            ("it", "nav.close") => "Chiudi",
            ("it", "nav.confirm") => "Conferma azione",
            ("it", "health.title") => "Stato del sistema",
            ("it", "health.component_status") => "Stato dei componenti",
            ("it", "health.application") => "Applicazione",
            ("it", "health.database") => "Database",
            ("it", "health.healthy") => "Operativo",
            ("it", "health.unavailable") => "Non disponibile",
            ("it", "health.server_status") => "Stato del server",
            ("it", "health.refresh") => "Aggiorna",
            ("it", "health.maintenance") => "Il servizio è in manutenzione.",
            ("it", "error.home") => "Torna alla home",
            ("it", "error.title") => "Impossibile completare la richiesta",
            (_, "nav.skip_content") => "Skip to content",
            (_, "nav.skip_navigation") => "Skip to navigation",
            (_, "nav.primary") => "Primary navigation",
            (_, "nav.information") => "Information",
            (_, "nav.home") => "Home",
            (_, "nav.instances") => "Instances",
            (_, "nav.login") => "Login",
            (_, "nav.about") => "About",
            (_, "nav.privacy") => "Privacy",
            (_, "nav.terms") => "Terms",
            (_, "nav.help") => "Help",
            (_, "nav.api") => "API",
            (_, "nav.close") => "Close",
            (_, "nav.confirm") => "Confirm action",
            (_, "health.title") => "System health",
            (_, "health.component_status") => "Component status",
            (_, "health.application") => "Application",
            (_, "health.database") => "Database",
            (_, "health.healthy") => "Healthy",
            (_, "health.unavailable") => "Unavailable",
            (_, "health.server_status") => "Server status",
            (_, "health.refresh") => "Refresh",
            (_, "health.maintenance") => "The service is in maintenance mode.",
            (_, "error.home") => "Return home",
            (_, "error.title") => "Request failed",
            (_, _) => "",
        }
    }
}

pub fn resolve(headers: &HeaderMap, query: Option<&str>) -> (Locale, bool) {
    let query_language = query.and_then(|query| {
        query.split('&').find_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            (percent_decode(key).as_deref() == Some("lang"))
                .then(|| percent_decode(value))
                .flatten()
        })
    });
    if let Some(language) = query_language {
        return match Locale::find(&language) {
            Some(locale) => (locale, true),
            None => (Locale::ENGLISH, false),
        };
    }

    if let Some(language) = cookie(headers, "lang") {
        return (Locale::find(language).unwrap_or(Locale::ENGLISH), false);
    }

    if let Some(language) = headers
        .get(axum::http::header::ACCEPT_LANGUAGE)
        .and_then(|value| value.to_str().ok())
        .and_then(best_accept_language)
    {
        return (language, false);
    }
    (Locale::ENGLISH, false)
}

pub fn preferences_accepted(headers: &HeaderMap) -> bool {
    let Some(value) = cookie(headers, "cookie_consent") else {
        return false;
    };
    let decoded = percent_decode(value);
    decoded
        .and_then(|decoded| serde_json::from_str::<serde_json::Value>(&decoded).ok())
        .and_then(|consent| {
            consent
                .get("preferences")
                .and_then(serde_json::Value::as_bool)
        })
        .unwrap_or(false)
}

pub async fn language_middleware(
    mut request: axum::http::Request<axum::body::Body>,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let request_headers = request.headers().clone();
    let is_localized_health = matches!(
        request.uri().path(),
        "/server/healthz" | "/healthz" | "/api/v1/server/healthz" | "/api/healthz"
    );
    let (locale, query_selected) = if is_localized_health {
        resolve(request.headers(), request.uri().query())
    } else {
        (Locale::ENGLISH, false)
    };
    let persist = query_selected && preferences_accepted(request.headers());
    request.extensions_mut().insert(locale);
    let mut response = next.run(request).await;
    let response_locale = if is_localized_health {
        locale
    } else if response.status().is_client_error() {
        resolve(&request_headers, None).0
    } else {
        locale
    };
    if let Ok(value) = axum::http::HeaderValue::from_str(response_locale.code) {
        response
            .headers_mut()
            .insert(header::CONTENT_LANGUAGE, value);
    }
    response.headers_mut().append(
        header::VARY,
        axum::http::HeaderValue::from_static("Accept-Language, Cookie"),
    );
    if persist
        && let Ok(value) = axum::http::HeaderValue::from_str(&format!(
            "lang={}; Max-Age=31536000; Path=/; SameSite=Lax; HttpOnly",
            locale.code
        ))
    {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                decoded.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let high = hex(bytes[index + 1])?;
                let low = hex(bytes[index + 2])?;
                decoded.push(high * 16 + low);
                index += 3;
            }
            b'%' => return None,
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(decoded).ok()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(axum::http::header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .find_map(|entry| {
            let (key, value) = entry.trim().split_once('=')?;
            (key == name).then_some(value)
        })
}

fn best_accept_language(value: &str) -> Option<Locale> {
    let mut choices = value
        .split(',')
        .filter_map(|part| {
            let mut pieces = part.trim().split(';');
            let code = pieces.next()?.trim();
            let quality = pieces
                .find_map(|piece| piece.trim().strip_prefix("q="))
                .and_then(|quality| quality.parse::<f32>().ok())
                .unwrap_or(1.0);
            (quality > 0.0).then_some((code, quality))
        })
        .collect::<Vec<_>>();
    choices.sort_by(|left, right| right.1.total_cmp(&left.1));
    choices.into_iter().find_map(|(code, _)| {
        let language = code.split('-').next().unwrap_or(code);
        Locale::find(language)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, middleware, routing::get};
    use tower::ServiceExt;

    fn headers(accept_language: &str, cookie_value: Option<&str>) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::ACCEPT_LANGUAGE,
            accept_language.parse().expect("valid language header"),
        );
        if let Some(cookie_value) = cookie_value {
            headers.insert(header::COOKIE, cookie_value.parse().expect("valid cookie"));
        }
        headers
    }

    #[test]
    fn locale_lookup_and_translations_cover_every_supported_language() {
        assert_eq!(Locale::find("EN"), Some(Locale::ENGLISH));
        assert_eq!(Locale::find("fr"), Some(LANGUAGES[2]));
        assert_eq!(Locale::find("unknown"), None);
        assert_eq!(LANGUAGES.len(), 6);

        let keys = [
            "nav.skip_content",
            "nav.skip_navigation",
            "nav.primary",
            "nav.information",
            "nav.home",
            "nav.instances",
            "nav.login",
            "nav.about",
            "nav.privacy",
            "nav.terms",
            "nav.help",
            "nav.api",
            "nav.close",
            "nav.confirm",
            "health.title",
            "health.component_status",
            "health.application",
            "health.database",
            "health.healthy",
            "health.unavailable",
            "health.server_status",
            "health.refresh",
            "health.maintenance",
            "error.home",
            "error.title",
        ];
        for locale in LANGUAGES {
            assert!(!locale.direction.is_empty());
            assert!(!locale.native_name.is_empty());
            for key in keys {
                assert!(!locale.text(key).is_empty(), "{}: {key}", locale.code);
            }
            assert_eq!(locale.text("missing.key"), "");
        }
    }

    #[test]
    fn explicit_query_precedes_cookie_and_header_with_safe_fallbacks() {
        let language_headers = headers("fr", Some("lang=de"));
        assert_eq!(
            resolve(&language_headers, Some("other=1&lang=ar")).0,
            Locale::find("ar").unwrap()
        );
        assert!(resolve(&language_headers, Some("lang=ar")).1);
        assert_eq!(
            resolve(&language_headers, Some("lang=invalid")).0,
            Locale::ENGLISH
        );
        assert!(!resolve(&language_headers, Some("lang=invalid")).1);
        assert_eq!(
            resolve(&language_headers, None).0,
            Locale::find("de").unwrap()
        );

        let no_cookie = headers("fr-CA,es;q=0.8", None);
        assert_eq!(resolve(&no_cookie, None).0, Locale::find("fr").unwrap());
        let unsupported = headers("zh;q=1, es;q=0.8", None);
        assert_eq!(resolve(&unsupported, None).0, Locale::find("es").unwrap());
        assert_eq!(
            resolve(&headers("*;q=1, en;q=0", None), None).0,
            Locale::ENGLISH
        );
        assert_eq!(resolve(&HeaderMap::new(), None).0, Locale::ENGLISH);
    }

    #[test]
    fn consent_cookie_and_language_percent_encoding_reject_malformed_values() {
        let accepted = headers(
            "en",
            Some("other=x; cookie_consent=%7B%22preferences%22%3Atrue%7D"),
        );
        assert!(preferences_accepted(&accepted));
        assert!(!preferences_accepted(&headers("en", None)));
        assert!(!preferences_accepted(&headers(
            "en",
            Some("cookie_consent=invalid")
        )));
        assert!(!preferences_accepted(&headers(
            "en",
            Some("cookie_consent=%7B%22preferences%22%3A%22true%22%7D")
        )));
        assert!(!preferences_accepted(&headers(
            "en",
            Some("cookie_consent=%7B%22preferences%22%3Afalse%7D")
        )));

        assert_eq!(percent_decode("lang=fr+CA"), Some("lang=fr CA".into()));
        assert_eq!(percent_decode("%E2%9C%93"), Some("✓".into()));
        assert_eq!(percent_decode("%"), None);
        assert_eq!(percent_decode("%2"), None);
        assert_eq!(percent_decode("%GG"), None);
        assert_eq!(percent_decode("%FF"), None);
        assert_eq!(hex(b'0'), Some(0));
        assert_eq!(hex(b'9'), Some(9));
        assert_eq!(hex(b'a'), Some(10));
        assert_eq!(hex(b'F'), Some(15));
        assert_eq!(hex(b'G'), None);
    }

    #[test]
    fn accept_language_quality_sorting_and_cookie_parsing_are_bounded() {
        assert_eq!(
            best_accept_language("de;q=0.2, it-IT;q=0.9, fr;q=0.5"),
            Locale::find("it")
        );
        assert_eq!(
            best_accept_language("fr;q=invalid, es;q=0"),
            Locale::find("fr")
        );
        assert_eq!(best_accept_language("zh, *;q=0.5"), None);
        assert_eq!(best_accept_language("fr;q=-1"), None);
        assert_eq!(cookie(&HeaderMap::new(), "lang"), None);
        assert_eq!(
            cookie(&headers("en", Some("other=x; lang=fr")), "lang"),
            Some("fr")
        );
        assert_eq!(
            cookie(&headers("en", Some("malformed; lang=ar")), "lang"),
            Some("ar")
        );
    }

    #[tokio::test]
    async fn middleware_localizes_health_errors_and_persists_consented_preferences() {
        let app = Router::new()
            .route(
                "/server/healthz",
                get(|| async { axum::http::StatusCode::OK }),
            )
            .route(
                "/ordinary",
                get(|| async { axum::http::StatusCode::BAD_REQUEST }),
            )
            .route("/success", get(|| async { axum::http::StatusCode::OK }))
            .layer(middleware::from_fn(language_middleware));

        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri("/server/healthz?lang=es")
                    .header(header::ACCEPT_LANGUAGE, "fr")
                    .header(
                        header::COOKIE,
                        "cookie_consent=%7B%22preferences%22%3Atrue%7D",
                    )
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.headers()[header::CONTENT_LANGUAGE], "es");
        assert_eq!(response.headers()[header::VARY], "Accept-Language, Cookie");
        assert!(
            response.headers()[header::SET_COOKIE]
                .to_str()
                .unwrap()
                .starts_with("lang=es;")
        );

        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri("/ordinary")
                    .header(header::ACCEPT_LANGUAGE, "de")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.headers()[header::CONTENT_LANGUAGE], "de");
        assert!(!response.headers().contains_key(header::SET_COOKIE));

        let response = app
            .oneshot(
                axum::http::Request::builder()
                    .uri("/success")
                    .header(header::ACCEPT_LANGUAGE, "ar")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.headers()[header::CONTENT_LANGUAGE], "en");
        assert!(!response.headers().contains_key(header::SET_COOKIE));
    }
}
