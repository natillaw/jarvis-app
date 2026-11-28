use super::*;
use crate::platform::{PowerAction, VolumeAction};
use serde_json::json;
use sysinfo::System;

pub struct Volume(pub Arc<SkillContext>);
pub struct Power(pub Arc<SkillContext>);
pub struct SystemStats;

#[async_trait]
impl Skill for Volume {
    fn name(&self) -> &str {
        "volume"
    }
    fn description(&self) -> String {
        "Sube, baja, silencia (alterna) o fija el volumen del sistema.".into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "required": ["action"], "properties": {
            "action": {"type": "string", "enum": ["up", "down", "mute", "set"]},
            "level": {"type": "integer", "minimum": 0, "maximum": 100, "description": "Solo con action=set"}}})
    }
    async fn run(&self, args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        let action = match require_str(&args, "action")? {
            "up" => VolumeAction::Up,
            "down" => VolumeAction::Down,
            "mute" => VolumeAction::Mute,
            "set" => {
                let level = args.get("level").and_then(Value::as_u64).ok_or_else(|| SkillError::Invalid("falta level".into()))?;
                VolumeAction::Set(level.min(100) as u8)
            }
            other => return Err(SkillError::Invalid(format!("acción desconocida: {other}"))),
        };
        self.0.platform.system.volume(action).map_err(SkillError::Failed)?;
        let l = call.lang;
        Ok(SkillOutput::text(match action {
            VolumeAction::Up => l.tr("Volumen arriba.", "Volume up."),
            VolumeAction::Down => l.tr("Volumen abajo.", "Volume down."),
            VolumeAction::Mute => l.tr("Silencio alternado.", "Mute toggled."),
            VolumeAction::Set(_) => l.tr("Volumen ajustado.", "Volume set."),
        }))
    }
}

#[async_trait]
impl Skill for Power {
    fn name(&self) -> &str {
        "power"
    }
    fn description(&self) -> String {
        "Apaga, reinicia, bloquea o suspende el equipo, o cancela un apagado pendiente. \
         Apagar y reiniciar piden confirmación al usuario."
            .into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "required": ["action"], "properties": {
            "action": {"type": "string", "enum": ["shutdown", "restart", "cancel", "lock", "sleep"]}}})
    }
    fn risk(&self, args: &Value) -> Risk {
        match str_arg(args, "action") {
            Some("shutdown" | "restart" | "sleep") => Risk::Confirm,
            _ => Risk::Safe,
        }
    }
    fn confirm_prompt(&self, args: &Value, lang: Lang) -> String {
        match str_arg(args, "action") {
            Some("restart") => lang
                .tr("¿Seguro que quieres reiniciar el equipo? Di «confirmo» o «cancela».", "Are you sure you want to restart? Say \"confirm\" or \"cancel\"."),
            Some("sleep") => lang.tr("¿Suspendo el equipo? Di «confirmo» o «cancela».", "Suspend the computer? Say \"confirm\" or \"cancel\"."),
            _ => lang
                .tr("¿Seguro que quieres apagar el equipo? Di «confirmo» o «cancela».", "Are you sure you want to shut down? Say \"confirm\" or \"cancel\"."),
        }
        .to_string()
    }
    async fn run(&self, args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        let action = match require_str(&args, "action")? {
            "shutdown" => PowerAction::Shutdown,
            "restart" => PowerAction::Restart,
            "cancel" => PowerAction::Cancel,
            "lock" => PowerAction::Lock,
            "sleep" => PowerAction::Sleep,
            other => return Err(SkillError::Invalid(format!("acción desconocida: {other}"))),
        };
        self.0.platform.system.power(action).map_err(SkillError::Failed)?;
        let l = call.lang;
        Ok(SkillOutput::text(match action {
            PowerAction::Shutdown => {
                l.tr("Apagando en 30 segundos. Di «cancela el apagado» para detenerlo.", "Shutting down in 30 seconds. Say \"cancel shutdown\" to stop it.")
            }
            PowerAction::Restart => l.tr("Reiniciando en 30 segundos.", "Restarting in 30 seconds."),
            PowerAction::Cancel => l.tr("Apagado cancelado.", "Shutdown cancelled."),
            PowerAction::Lock => l.tr("Equipo bloqueado.", "Computer locked."),
            PowerAction::Sleep => l.tr("Suspendiendo.", "Going to sleep."),
        }))
    }
}

#[async_trait]
impl Skill for SystemStats {
    fn name(&self) -> &str {
        "system_stats"
    }
    fn description(&self) -> String {
        "Informa del uso de CPU, memoria y disco del equipo.".into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "properties": {}})
    }
    async fn run(&self, _args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        // La CPU se mide entre dos muestras; la primera lectura siempre es 0.
        let mut sys = System::new().map_err(|e| SkillError::Failed(format!("no se pudo leer el sistema: {e}")))?;
        sys.refresh_cpu_usage();
        tokio::time::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL).await;
        sys.refresh_cpu_usage();
        sys.refresh_memory();
        let cpu = sys.global_cpu_usage().round() as u32;
        let (used, total) = (sys.used_memory() as f64, sys.total_memory().max(1) as f64);
        let ram = (used / total * 100.0).round() as u32;
        let total_gb = total / 1024f64.powi(3);
        let l = call.lang;
        Ok(SkillOutput::with_data(
            l.tr(&format!("CPU al {cpu} %. RAM al {ram} % de {total_gb:.1} GB."), &format!("CPU at {cpu}%. RAM at {ram}% of {total_gb:.1} GB.")),
            json!({"cpu_percent": cpu, "ram_percent": ram, "ram_total_gb": (total_gb * 10.0).round() / 10.0}),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::testutil::test_ctx;

    #[tokio::test]
    async fn volume_actions_reach_the_platform() {
        let (ctx, fake, _d) = test_ctx();
        let v = Volume(ctx);
        let call = Call { lang: Lang::Es };
        v.run(json!({"action": "up"}), &call).await.unwrap();
        v.run(json!({"action": "set", "level": 250}), &call).await.unwrap();
        assert_eq!(*fake.system.volume.lock().unwrap(), vec![VolumeAction::Up, VolumeAction::Set(100)]);
        assert!(v.run(json!({"action": "set"}), &call).await.is_err());
        assert!(v.run(json!({"action": "explode"}), &call).await.is_err());
    }

    #[test]
    fn only_destructive_power_actions_need_confirmation() {
        let (ctx, _f, _d) = test_ctx();
        let p = Power(ctx);
        for (a, risk) in [("shutdown", Risk::Confirm), ("restart", Risk::Confirm), ("sleep", Risk::Confirm), ("cancel", Risk::Safe), ("lock", Risk::Safe)] {
            assert_eq!(p.risk(&json!({"action": a})), risk, "{a}");
        }
    }

    #[tokio::test]
    async fn stats_report_plausible_numbers() {
        let out = SystemStats.run(json!({}), &Call { lang: Lang::En }).await.unwrap();
        let d = out.data.unwrap();
        assert!(d["ram_percent"].as_u64().unwrap() <= 100 && d["cpu_percent"].as_u64().unwrap() <= 100);
        assert!(d["ram_total_gb"].as_f64().unwrap() > 0.0);
    }
}
