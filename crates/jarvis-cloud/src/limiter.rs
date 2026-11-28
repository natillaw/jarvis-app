use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Frena la adivinación del token: tras `max` intentos fallidos en la ventana, esa IP queda bloqueada hasta que pase.
pub struct FailureLimiter {
    max: u32,
    window: Duration,
    map: Mutex<HashMap<IpAddr, (u32, Instant)>>,
}

impl FailureLimiter {
    pub fn new(max: u32, window: Duration) -> Self {
        Self { max, window, map: Mutex::default() }
    }

    pub fn is_blocked(&self, ip: IpAddr) -> bool {
        let mut map = self.map.lock().unwrap();
        match map.get(&ip) {
            Some((n, since)) if since.elapsed() < self.window => *n >= self.max,
            Some(_) => {
                map.remove(&ip);
                false
            }
            None => false,
        }
    }

    pub fn record_failure(&self, ip: IpAddr) {
        let mut map = self.map.lock().unwrap();
        // Evita que el mapa crezca sin límite con IPs que no vuelven.
        if map.len() > 10_000 {
            map.retain(|_, (_, since)| since.elapsed() < self.window);
        }
        let entry = map.entry(ip).or_insert((0, Instant::now()));
        if entry.1.elapsed() >= self.window {
            *entry = (0, Instant::now());
        }
        entry.0 += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_after_max_failures_per_ip_and_recovers() {
        let l = FailureLimiter::new(3, Duration::from_millis(80));
        let (a, b): (IpAddr, IpAddr) = ("1.1.1.1".parse().unwrap(), "2.2.2.2".parse().unwrap());
        for _ in 0..2 {
            l.record_failure(a);
        }
        assert!(!l.is_blocked(a));
        l.record_failure(a);
        assert!(l.is_blocked(a));
        assert!(!l.is_blocked(b), "otra IP no se ve afectada");
        std::thread::sleep(Duration::from_millis(100));
        assert!(!l.is_blocked(a), "la ventana expira");
    }
}
