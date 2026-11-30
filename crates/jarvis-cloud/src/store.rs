//! Almacenamiento de memorias y mensajes: PostgreSQL, memoria RAM (pruebas/desarrollo) o desactivado.

use async_trait::async_trait;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions, PgSslMode};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Mutex;

#[derive(Debug, thiserror::Error)]
#[error("almacenamiento: {0}")]
pub struct StoreError(pub String);

impl From<sqlx::Error> for StoreError {
    fn from(e: sqlx::Error) -> Self {
        StoreError(e.to_string())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MemoryRow {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MessageRow {
    pub role: String,
    pub content: String,
}

#[async_trait]
pub trait Store: Send + Sync {
    /// ¿Guarda de verdad? (Con `NullStore` la memoria cloud queda deshabilitada.)
    fn enabled(&self) -> bool;
    /// ¿Responde el almacén ahora mismo? (para `/health`)
    async fn ping(&self) -> bool {
        true
    }
    async fn upsert_memory(&self, user: &str, key: &str, value: &str) -> Result<(), StoreError>;
    async fn list_memories(&self, user: &str, limit: i64) -> Result<Vec<MemoryRow>, StoreError>;
    async fn save_message(&self, user: &str, role: &str, content: &str) -> Result<(), StoreError>;
    /// Los últimos `limit` mensajes en orden cronológico.
    async fn recent_messages(&self, user: &str, limit: i64) -> Result<Vec<MessageRow>, StoreError>;
    /// Copias de los archivos de estado (temporizadores, tareas...) para sobrevivir a discos efímeros (Render, Fly sin volumen).
    async fn blob_put(&self, _name: &str, _data: &[u8]) -> Result<(), StoreError> {
        Ok(())
    }
    async fn blob_get(&self, _name: &str) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(None)
    }
    async fn blob_names(&self) -> Result<Vec<String>, StoreError> {
        Ok(vec![])
    }
}

// ───────────────────────── Sin almacenamiento ─────────────────────────

pub struct NullStore;

#[async_trait]
impl Store for NullStore {
    fn enabled(&self) -> bool {
        false
    }
    async fn upsert_memory(&self, _: &str, _: &str, _: &str) -> Result<(), StoreError> {
        Ok(())
    }
    async fn list_memories(&self, _: &str, _: i64) -> Result<Vec<MemoryRow>, StoreError> {
        Ok(vec![])
    }
    async fn save_message(&self, _: &str, _: &str, _: &str) -> Result<(), StoreError> {
        Ok(())
    }
    async fn recent_messages(&self, _: &str, _: i64) -> Result<Vec<MessageRow>, StoreError> {
        Ok(vec![])
    }
}

// ───────────────────────── En memoria ─────────────────────────

#[derive(Default)]
pub struct MemStore {
    memories: Mutex<HashMap<(String, String), String>>,
    messages: Mutex<Vec<(String, MessageRow)>>,
    blobs: Mutex<HashMap<String, Vec<u8>>>,
}

#[async_trait]
impl Store for MemStore {
    fn enabled(&self) -> bool {
        true
    }
    async fn upsert_memory(&self, user: &str, key: &str, value: &str) -> Result<(), StoreError> {
        self.memories.lock().unwrap().insert((user.into(), key.to_lowercase()), value.into());
        Ok(())
    }
    async fn list_memories(&self, user: &str, limit: i64) -> Result<Vec<MemoryRow>, StoreError> {
        let mut v: Vec<MemoryRow> = self
            .memories
            .lock()
            .unwrap()
            .iter()
            .filter(|((u, _), _)| u == user)
            .map(|((_, k), val)| MemoryRow { key: k.clone(), value: val.clone() })
            .collect();
        v.sort_by(|a, b| a.key.cmp(&b.key));
        v.truncate(limit.max(0) as usize);
        Ok(v)
    }
    async fn save_message(&self, user: &str, role: &str, content: &str) -> Result<(), StoreError> {
        self.messages.lock().unwrap().push((user.into(), MessageRow { role: role.into(), content: content.into() }));
        Ok(())
    }
    async fn recent_messages(&self, user: &str, limit: i64) -> Result<Vec<MessageRow>, StoreError> {
        let all: Vec<MessageRow> = self.messages.lock().unwrap().iter().filter(|(u, _)| u == user).map(|(_, m)| m.clone()).collect();
        let skip = all.len().saturating_sub(limit.max(0) as usize);
        Ok(all[skip..].to_vec())
    }
    async fn blob_put(&self, name: &str, data: &[u8]) -> Result<(), StoreError> {
        self.blobs.lock().unwrap().insert(name.into(), data.to_vec());
        Ok(())
    }
    async fn blob_get(&self, name: &str) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(self.blobs.lock().unwrap().get(name).cloned())
    }
    async fn blob_names(&self) -> Result<Vec<String>, StoreError> {
        let mut v: Vec<String> = self.blobs.lock().unwrap().keys().cloned().collect();
        v.sort();
        Ok(v)
    }
}

// ───────────────────────── PostgreSQL ─────────────────────────

pub struct PgStore {
    pool: PgPool,
}

impl PgStore {
    /// Conecta y crea las tablas si no existen (mismo esquema que la versión de Node).
    pub async fn connect(url: &str, ssl: bool) -> Result<Self, StoreError> {
        let opts = PgConnectOptions::from_str(url).map_err(|e| StoreError(e.to_string()))?.ssl_mode(if ssl { PgSslMode::Require } else { PgSslMode::Prefer });
        let pool = PgPoolOptions::new().max_connections(5).acquire_timeout(std::time::Duration::from_secs(8)).connect_with(opts).await?;
        let store = Self { pool };
        store.init().await?;
        Ok(store)
    }

    async fn init(&self) -> Result<(), StoreError> {
        for stmt in [
            "CREATE TABLE IF NOT EXISTS jarvis_memories (
                id BIGSERIAL PRIMARY KEY,
                user_id TEXT NOT NULL,
                memory_key TEXT NOT NULL,
                memory_value TEXT NOT NULL,
                source TEXT DEFAULT 'conversation',
                created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                UNIQUE(user_id, memory_key))",
            "CREATE INDEX IF NOT EXISTS jarvis_memories_user_idx ON jarvis_memories(user_id)",
            "CREATE TABLE IF NOT EXISTS jarvis_messages (
                id BIGSERIAL PRIMARY KEY,
                user_id TEXT NOT NULL,
                role TEXT NOT NULL CHECK (role IN ('user','assistant')),
                content TEXT NOT NULL,
                created_at TIMESTAMPTZ NOT NULL DEFAULT NOW())",
            "CREATE INDEX IF NOT EXISTS jarvis_messages_user_time_idx ON jarvis_messages(user_id, created_at DESC)",
            "CREATE TABLE IF NOT EXISTS jarvis_blobs (
                name TEXT PRIMARY KEY,
                data BYTEA NOT NULL,
                updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW())",
        ] {
            sqlx::query(stmt).execute(&self.pool).await?;
        }
        Ok(())
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
}

#[async_trait]
impl Store for PgStore {
    fn enabled(&self) -> bool {
        true
    }

    async fn ping(&self) -> bool {
        matches!(tokio::time::timeout(std::time::Duration::from_secs(3), sqlx::query("SELECT 1").execute(&self.pool)).await, Ok(Ok(_)))
    }

    async fn upsert_memory(&self, user: &str, key: &str, value: &str) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO jarvis_memories (user_id, memory_key, memory_value) VALUES ($1, $2, $3)
             ON CONFLICT (user_id, memory_key) DO UPDATE SET memory_value = EXCLUDED.memory_value, updated_at = NOW()",
        )
        .bind(user)
        .bind(key.to_lowercase())
        .bind(value)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn list_memories(&self, user: &str, limit: i64) -> Result<Vec<MemoryRow>, StoreError> {
        let rows = sqlx::query("SELECT memory_key, memory_value FROM jarvis_memories WHERE user_id = $1 ORDER BY updated_at DESC LIMIT $2")
            .bind(user)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows.iter().map(|r| MemoryRow { key: r.get("memory_key"), value: r.get("memory_value") }).collect())
    }

    async fn save_message(&self, user: &str, role: &str, content: &str) -> Result<(), StoreError> {
        sqlx::query("INSERT INTO jarvis_messages (user_id, role, content) VALUES ($1, $2, $3)").bind(user).bind(role).bind(content).execute(&self.pool).await?;
        Ok(())
    }

    async fn recent_messages(&self, user: &str, limit: i64) -> Result<Vec<MessageRow>, StoreError> {
        let rows = sqlx::query("SELECT role, content FROM jarvis_messages WHERE user_id = $1 ORDER BY created_at DESC, id DESC LIMIT $2")
            .bind(user)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;
        let mut v: Vec<MessageRow> = rows.iter().map(|r| MessageRow { role: r.get("role"), content: r.get("content") }).collect();
        v.reverse();
        Ok(v)
    }

    async fn blob_put(&self, name: &str, data: &[u8]) -> Result<(), StoreError> {
        sqlx::query("INSERT INTO jarvis_blobs (name, data) VALUES ($1, $2) ON CONFLICT (name) DO UPDATE SET data = EXCLUDED.data, updated_at = NOW()")
            .bind(name)
            .bind(data)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn blob_get(&self, name: &str) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(sqlx::query("SELECT data FROM jarvis_blobs WHERE name = $1").bind(name).fetch_optional(&self.pool).await?.map(|r| r.get("data")))
    }

    async fn blob_names(&self) -> Result<Vec<String>, StoreError> {
        Ok(sqlx::query("SELECT name FROM jarvis_blobs ORDER BY name").fetch_all(&self.pool).await?.iter().map(|r| r.get("name")).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// URL de la base de pruebas. En CI (`REQUIRE_PG=1`) es obligatoria; en local, si no hay Postgres, se omite con un aviso.
    pub async fn pg_test_store() -> Option<PgStore> {
        let url = std::env::var("TEST_DATABASE_URL").unwrap_or_else(|_| "postgresql://taskmanager:taskmanager@localhost:5432/jarvis_cloud_test".into());
        match PgStore::connect(&url, false).await {
            Ok(s) => {
                sqlx::query("TRUNCATE jarvis_memories, jarvis_messages, jarvis_blobs").execute(s.pool()).await.unwrap();
                Some(s)
            }
            Err(e) if std::env::var("REQUIRE_PG").is_ok() => panic!("REQUIRE_PG está activo pero no hay Postgres: {e}"),
            Err(e) => {
                eprintln!("(prueba omitida: no hay Postgres: {e})");
                None
            }
        }
    }

    async fn contract(store: &dyn Store) {
        store.upsert_memory("u1", "Color Favorito", "azul").await.unwrap();
        store.upsert_memory("u1", "color favorito", "verde").await.unwrap(); // misma clave: actualiza
        store.upsert_memory("u2", "color favorito", "rojo").await.unwrap();
        let m = store.list_memories("u1", 10).await.unwrap();
        assert_eq!(m, vec![MemoryRow { key: "color favorito".into(), value: "verde".into() }]);
        assert_eq!(store.list_memories("u2", 10).await.unwrap()[0].value, "rojo");

        for (i, role) in ["user", "assistant", "user"].iter().enumerate() {
            store.save_message("u1", role, &format!("m{i}")).await.unwrap();
        }
        store.save_message("u2", "user", "otro usuario").await.unwrap();
        let recent = store.recent_messages("u1", 2).await.unwrap();
        assert_eq!(recent.iter().map(|m| m.content.as_str()).collect::<Vec<_>>(), vec!["m1", "m2"], "últimos 2, en orden cronológico");
        assert_eq!(recent[0].role, "assistant");

        assert!(store.blob_get("tasks.json").await.unwrap().is_none());
        store.blob_put("tasks.json", b"uno").await.unwrap();
        store.blob_put("tasks.json", b"dos").await.unwrap(); // misma clave: reemplaza
        store.blob_put("jobs.json", &[0, 255, 7]).await.unwrap(); // binario arbitrario
        assert_eq!(store.blob_get("tasks.json").await.unwrap().unwrap(), b"dos");
        assert_eq!(store.blob_get("jobs.json").await.unwrap().unwrap(), vec![0, 255, 7]);
        assert_eq!(store.blob_names().await.unwrap(), vec!["jobs.json", "tasks.json"]);
    }

    #[tokio::test]
    async fn memory_store_follows_the_contract() {
        contract(&MemStore::default()).await;
    }

    #[tokio::test]
    async fn postgres_store_follows_the_same_contract() {
        if let Some(pg) = pg_test_store().await {
            contract(&pg).await;
            // la restricción de la tabla rechaza roles inválidos
            assert!(pg.save_message("u1", "system", "x").await.is_err());
        }
    }

    #[tokio::test]
    async fn null_store_is_disabled_and_empty() {
        let s = NullStore;
        assert!(!s.enabled());
        s.upsert_memory("u", "k", "v").await.unwrap();
        assert!(s.list_memories("u", 5).await.unwrap().is_empty());
    }
}
