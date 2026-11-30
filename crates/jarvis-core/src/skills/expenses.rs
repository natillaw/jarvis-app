use super::*;
use crate::life::{money, to_cents, ExpenseBoard};
use chrono::{Local, Utc};
use serde_json::json;

/// Gastos simples: «gasté 15 en el almuerzo». Resumen semanal o mensual por categoría.
pub struct ExpensesSkill(pub Arc<SkillContext>);

#[async_trait]
impl Skill for ExpensesSkill {
    fn name(&self) -> &str {
        "expenses"
    }
    fn description(&self) -> String {
        "Registro de gastos. add apunta un gasto (amount, category como comida/transporte/ocio, note opcional); \
         summary da el total y el desglose por categoría de un periodo (week, last_week, month); list muestra los últimos; \
         remove borra uno por id. No calcula nada que no esté registrado."
            .into()
    }
    fn parameters(&self) -> Value {
        json!({"type": "object", "required": ["action"], "properties": {
            "action": {"type": "string", "enum": ["add", "summary", "list", "remove"]},
            "amount": {"type": "number", "description": "Monto en la moneda del usuario (add)"},
            "category": {"type": "string"}, "note": {"type": "string"},
            "period": {"type": "string", "enum": ["week", "last_week", "month"], "description": "summary (por defecto week)"},
            "id": {"type": "integer"}}})
    }
    async fn run(&self, args: Value, call: &Call) -> Result<SkillOutput, SkillError> {
        let l = call.lang;
        let sym = self.0.config.currency.as_str();
        let board = &self.0.expenses;
        match require_str(&args, "action")? {
            "add" => {
                let cents = args
                    .get("amount")
                    .and_then(Value::as_f64)
                    .and_then(to_cents)
                    .ok_or_else(|| SkillError::Invalid("amount debe ser un número positivo (máx. 10 000 000)".into()))?;
                let e = board.add(cents, str_arg(&args, "category").unwrap_or(""), str_arg(&args, "note").unwrap_or(""))?;
                Ok(SkillOutput::with_data(
                    l.tr(&format!("Anotado: {} en {}.", money(e.cents, sym), e.category), &format!("Logged: {} on {}.", money(e.cents, sym), e.category)),
                    json!({"id": e.id}),
                ))
            }
            "summary" => {
                let period = str_arg(&args, "period").unwrap_or("week");
                let (from, to) =
                    ExpenseBoard::period(period, Local::now().date_naive()).ok_or_else(|| SkillError::Invalid(format!("periodo no válido: {period}")))?;
                let (total, by) = board.summary(from, to);
                let name = match period {
                    "last_week" => l.tr("la semana pasada", "last week"),
                    "month" => l.tr("este mes", "this month"),
                    _ => l.tr("esta semana", "this week"),
                };
                if total == 0 {
                    return Ok(SkillOutput::text(l.tr(&format!("No hay gastos registrados {name}."), &format!("No expenses logged {name}."))));
                }
                let parts: Vec<String> = by.iter().map(|(c, v)| format!("{c} {}", money(*v, sym))).collect();
                Ok(SkillOutput::with_data(
                    l.tr(
                        &format!("Llevas {} {name}: {}.", money(total, sym), parts.join(", ")),
                        &format!("You've spent {} {name}: {}.", money(total, sym), parts.join(", ")),
                    ),
                    json!({"total_cents": total, "by_category": by}),
                ))
            }
            "list" => {
                let items = board.between(Utc::now() - chrono::Duration::days(30), Utc::now() + chrono::Duration::hours(1));
                if items.is_empty() {
                    return Ok(SkillOutput::text(l.tr("No hay gastos recientes.", "No recent expenses.")));
                }
                let lines: Vec<String> = items
                    .iter()
                    .take(10)
                    .map(|e| {
                        format!("#{} {} {}{}", e.id, money(e.cents, sym), e.category, if e.note.is_empty() { String::new() } else { format!(" ({})", e.note) })
                    })
                    .collect();
                Ok(SkillOutput::with_data(lines.join("; "), json!(items)))
            }
            "remove" => {
                let id = args.get("id").and_then(Value::as_u64).ok_or_else(|| SkillError::Invalid("falta «id»".into()))?;
                Ok(SkillOutput::text(if board.remove(id)? {
                    l.tr("Borrado.", "Removed.")
                } else {
                    l.tr("No encontré ese gasto.", "I couldn't find that expense.")
                }))
            }
            other => Err(SkillError::Invalid(format!("acción desconocida: {other}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::testutil::test_ctx;

    #[tokio::test]
    async fn logs_and_summarizes_spending_with_exact_amounts() {
        let (ctx, _f, _d) = test_ctx();
        let s = ExpensesSkill(ctx);
        let call = Call { lang: Lang::Es };
        let o = s.run(json!({"action": "add", "amount": 15.5, "category": "Comida", "note": "almuerzo"}), &call).await.unwrap();
        assert_eq!(o.text, "Anotado: $15.50 en comida.");
        s.run(json!({"action": "add", "amount": 4.5, "category": "comida"}), &call).await.unwrap();
        s.run(json!({"action": "add", "amount": 10, "category": "ocio"}), &call).await.unwrap();
        let o = s.run(json!({"action": "summary", "period": "month"}), &call).await.unwrap();
        assert_eq!(o.text, "Llevas $30 este mes: comida $20, ocio $10.");
        assert_eq!(o.data.unwrap()["total_cents"], 3000);
        assert!(s.run(json!({"action": "list"}), &call).await.unwrap().text.contains("almuerzo"));
        assert_eq!(s.run(json!({"action": "remove", "id": 3}), &call).await.unwrap().text, "Borrado.");
        assert_eq!(s.run(json!({"action": "summary", "period": "last_week"}), &call).await.unwrap().text, "No hay gastos registrados la semana pasada.");
    }

    #[tokio::test]
    async fn rejects_nonsense_amounts_and_periods() {
        let (ctx, _f, _d) = test_ctx();
        let s = ExpensesSkill(ctx.clone());
        let call = Call { lang: Lang::Es };
        for bad in [
            json!({"action": "add"}),
            json!({"action": "add", "amount": -5}),
            json!({"action": "add", "amount": 0}),
            json!({"action": "add", "amount": "mucho"}),
            json!({"action": "add", "amount": 1e12}),
            json!({"action": "summary", "period": "año"}),
        ] {
            assert!(s.run(bad.clone(), &call).await.is_err(), "{bad}");
        }
        assert!(ctx.expenses.between(Utc::now() - chrono::Duration::days(1), Utc::now() + chrono::Duration::days(1)).is_empty());
    }
}
