//! Aprobar desde el móvil las acciones de riesgo que se piden en remoto («apaga mi PC»).
//!
//! Dos secretos independientes protegen el flujo: pedirlo exige el `AUTH_TOKEN`; aprobarlo exige el aviso que solo le llega
//! al tema privado de ntfy del usuario. Los botones duran 2 minutos, son de un solo uso (el PC consume la aprobación) y
//! van firmados por acción.

use crate::actions;
use crate::relay::Relay;
use jarvis_core::notify::{Ntfy, Push, PushAction};
use std::sync::Arc;

/// Duración de los botones de aprobación; igual que la aprobación pendiente en el PC.
pub const TTL_SECS: i64 = 120;

/// Activa el aviso con botones «Aprobar» / «Rechazar» cada vez que el PC deja algo pendiente.
pub fn install(relay: &Relay, ntfy: Arc<Ntfy>, public_url: String, key: String) {
    let hook: crate::relay::ConfirmationHook = Arc::new(move |id: String, prompt: String| {
        let now = chrono::Utc::now().timestamp();
        let mut p = Push::new("Aprobar en el PC", format!("{prompt}\nCaduca en 2 minutos."), 5);
        for (label, kind) in [("Aprobar", "pcok"), ("Rechazar", "pcno")] {
            p.actions.push(PushAction { label: label.into(), url: actions::url_ttl(&public_url, &key, kind, &id, now, TTL_SECS) });
        }
        let ntfy = ntfy.clone();
        tokio::spawn(async move {
            if let Err(e) = ntfy.send(&p).await {
                tracing::warn!("{e}");
            }
        });
    });
    *relay.approval_hook.lock().unwrap() = Some(hook);
}
