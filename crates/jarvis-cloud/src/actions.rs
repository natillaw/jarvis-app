//! Botones de las notificaciones: URLs firmadas con HMAC-SHA256 que permiten UNA acción concreta sobre UN elemento
//! («tarea 7 hecha»). Así el token del servidor nunca viaja por ntfy y un botón filtrado solo sirve para eso (y caduca).

use hmac::{Hmac, KeyInit, Mac};
use jarvis_core::notify::{ActionBuilder, ActionTarget, PushAction};
use sha2::Sha256;
use std::sync::Arc;
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;

/// Días de validez de un botón.
pub const TTL_DAYS: i64 = 7;

pub fn sign(key: &str, kind: &str, id: &str, exp: i64) -> String {
    let mut mac = HmacSha256::new_from_slice(key.as_bytes()).expect("HMAC acepta cualquier longitud de clave");
    mac.update(format!("jarvis-action:{kind}:{id}:{exp}").as_bytes());
    mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

pub fn verify(key: &str, kind: &str, id: &str, exp: i64, sig: &str) -> bool {
    sign(key, kind, id, exp).as_bytes().ct_eq(sig.as_bytes()).into()
}

pub fn url(public_url: &str, key: &str, kind: &str, id: &str, now: i64) -> String {
    url_ttl(public_url, key, kind, id, now, TTL_DAYS * 24 * 3600)
}

pub fn url_ttl(public_url: &str, key: &str, kind: &str, id: &str, now: i64, ttl_secs: i64) -> String {
    let exp = now + ttl_secs;
    format!("{}/a/{kind}/{id}/{exp}/{}", public_url.trim_end_matches('/'), sign(key, kind, id, exp))
}

/// Constructor de botones para los avisos. Sin URL pública no hay botones (el aviso sale igual).
pub fn builder(public_url: Option<String>, key: String) -> Option<ActionBuilder> {
    let base = public_url?;
    Some(Arc::new(move |t: ActionTarget| {
        let (label, kind, id) = match t {
            ActionTarget::TaskDone(i) => ("Hecha", "done", i),
            ActionTarget::TaskSnooze(i) => ("Posponer 1 h", "snooze", i),
            ActionTarget::JobFollowedUp(i) => ("Ya respondí", "job", i),
        };
        Some(PushAction { label: label.into(), url: url(&base, &key, kind, &id.to_string(), chrono::Utc::now().timestamp()) })
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "token-de-pruebas-de-32-caracteres-ok";

    #[test]
    fn signatures_bind_kind_id_and_expiry_and_depend_on_the_key() {
        let s = sign(KEY, "done", "7", 1000);
        assert!(verify(KEY, "done", "7", 1000, &s));
        assert!(!verify(KEY, "snooze", "7", 1000, &s), "otro tipo de acción");
        assert!(!verify(KEY, "done", "8", 1000, &s), "otro elemento");
        assert!(!verify(KEY, "done", "7", 1001, &s), "otra caducidad");
        assert!(!verify("otra-clave-distinta-de-32-caracteres", "done", "7", 1000, &s));
        assert!(!verify(KEY, "done", "7", 1000, "") && !verify(KEY, "done", "7", 1000, &s[..10]));
    }

    #[test]
    fn urls_never_contain_the_server_token() {
        let u = url("https://j.example.com/", KEY, "done", "7", 0);
        assert!(u.starts_with("https://j.example.com/a/done/7/") && !u.contains(KEY), "{u}");
        let b = builder(Some("https://j.example.com".into()), KEY.into()).unwrap();
        let a = b(ActionTarget::TaskSnooze(3)).unwrap();
        assert_eq!(a.label, "Posponer 1 h");
        assert!(a.url.contains("/a/snooze/3/") && !a.url.contains(KEY));
        assert!(builder(None, KEY.into()).is_none());
    }
}
