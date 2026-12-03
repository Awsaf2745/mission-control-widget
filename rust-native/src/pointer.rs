// The pointer thread. While the window lets clicks through it gets no mouse events, so (like Electron's
// forwarded mouse moves) this polls the cursor: fast while it is near the widget, slowly otherwise. It
// wakes the UI only when the pointer crosses into or out of the widget, or when the pet's eyes should
// move by a visible amount. It also lights up the Extreme mode glow line over the taskbar.
use crate::app::Pointer;
use eframe::egui::{self, pos2, vec2};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub fn spawn(ptr: Arc<Mutex<Pointer>>, ctx: egui::Context) {
    std::thread::Builder::new()
        .name("mc-pointer".into())
        .spawn(move || {
            let mut shake = Shake::default();
            loop {
                let near = tick(&ptr, &ctx, &mut shake);
                std::thread::sleep(Duration::from_millis(if near || shake.busy() { 16 } else { 33 }));
            }
        })
        .ok();
}

/// Shake detection: a shake is many big swings back and forth, covering a lot of distance, within about
/// a second and a half (anywhere on screen). Works in physical pixels, scaled to the display.
#[derive(Default)]
struct Shake {
    trail: std::collections::VecDeque<(std::time::Instant, f64, f64)>,
    cooldown: Option<std::time::Instant>,
}

impl Shake {
    fn busy(&self) -> bool {
        self.trail.len() > 1
    }

    /// Returns true when a shake has just happened.
    fn feed(&mut self, x: f64, y: f64, scale: f64) -> bool {
        self.feed_at(std::time::Instant::now(), x, y, scale)
    }

    fn feed_at(&mut self, now: std::time::Instant, x: f64, y: f64, scale: f64) -> bool {
        if self.trail.back().is_some_and(|(_, px, py)| (px - x).abs() < 0.5 && (py - y).abs() < 0.5) {
            // still: let the trail age out
        } else {
            self.trail.push_back((now, x, y));
        }
        while self.trail.front().is_some_and(|(t, _, _)| now.duration_since(*t).as_secs_f32() > 1.6) {
            self.trail.pop_front();
        }
        if self.cooldown.is_some_and(|t| now.duration_since(t).as_secs_f32() < 2.5) || self.trail.len() < 12 {
            return false;
        }
        // count direction reversals of meaningful moves on each axis, and the distance covered
        // only big swings count (ignores normal pointing and small wiggles)
        let min_step = 40.0 * scale;
        let (mut rev, mut dist) = (0u32, 0.0f64);
        for axis in 0..2 {
            let mut last_sign = 0i8;
            let mut acc = 0.0f64;
            for w in self.trail.iter().collect::<Vec<_>>().windows(2) {
                let d = if axis == 0 { w[1].1 - w[0].1 } else { w[1].2 - w[0].2 };
                acc += d;
                if acc.abs() >= min_step {
                    let sign = if acc > 0.0 { 1 } else { -1 };
                    if last_sign != 0 && sign != last_sign {
                        rev += 1;
                    }
                    last_sign = sign;
                    dist += acc.abs();
                    acc = 0.0;
                }
            }
        }
        if std::env::var_os("MC_DIAG_SHAKE").is_some() && rev >= 2 {
            eprintln!("[shake] rev={rev} dist={dist:.0} pts={} span={:.2}s scale={scale}", self.trail.len(), self.trail.back().map(|b| b.0.duration_since(self.trail[0].0).as_secs_f32()).unwrap_or(0.0));
        }
        // a real, sustained shake: many swings back and forth covering a lot of ground in ~1.5 s
        if rev >= 10 && dist >= 2800.0 * scale {
            self.trail.clear();
            self.cooldown = Some(now);
            return true;
        }
        false
    }
}

fn tick(ptr: &Arc<Mutex<Pointer>>, ctx: &egui::Context, shake: &mut Shake) -> bool {
    let Some((cx, cy)) = crate::platform::cursor() else { return false };
    let mut p = ptr.lock().unwrap();
    if !p.ready {
        return false;
    }
    if shake.feed(cx, cy, p.ppp.max(0.5) as f64) {
        p.shakes += 1;
        ctx.request_repaint();
    }
    let ppp = p.ppp.max(0.1) as f64;
    let local = pos2(((cx - p.origin.0) / ppp) as f32, ((cy - p.origin.1) / ppp) as f32);
    let near = local.x > -40.0 && local.x < crate::app::WIN_W + 40.0 && local.y > -40.0 && local.y < crate::app::WIN_H + 40.0;
    let hit = p.hits.iter().any(|r| r.contains(local));
    let mut wake = hit != p.hit;
    p.hit = hit;
    let moved = p.pos.map(|q| q.distance(local) > 0.5).unwrap_or(true);
    p.pos = Some(local);
    // Eyes follow the pointer anywhere on screen (app.js pet.look)
    let d = local - p.pet_center;
    let len = d.length().max(1.0);
    let k = (len / 260.0).min(1.0);
    let mut t = vec2(d.x / len * 3.6 * k, d.y / len * 2.2 * k);
    if p.think {
        t = vec2(2.5, -1.8);
    }
    // Ignore sub-pixel changes so distant mouse movement does not keep the window repainting
    if (t.x - p.eye_target.x).abs() >= 0.4 || (t.y - p.eye_target.y).abs() >= 0.4 {
        p.eye_target = t;
        wake = true;
    }
    if hit && moved {
        wake = true; // hover effects inside the widget
    }
    // Extreme mode: the taskbar glow line lights up under the pointer
    let hot = p.taskbar.is_some_and(|(x, y, w, h)| cx >= x && cx <= x + w && cy >= y && cy <= y + h);
    if hot != p.edge_hot {
        p.edge_hot = hot;
        drop(p);
        crate::backend::emit("edge-hot", hot);
        wake = true;
    } else {
        drop(p);
    }
    if wake {
        ctx.request_repaint();
    }
    near
}

#[cfg(test)]
mod tests {
    use super::Shake;
    use std::time::{Duration, Instant};

    /// Feeds a path sampled every 33 ms (the pointer thread's pace when away from the widget).
    fn run(path: impl Fn(f64) -> (f64, f64), secs: f64) -> u32 {
        let mut s = Shake::default();
        let t0 = Instant::now();
        let mut n = 0;
        let mut t = 0.0;
        while t <= secs {
            let (x, y) = path(t);
            if s.feed_at(t0 + Duration::from_secs_f64(t), x, y, 1.0) {
                n += 1;
            }
            t += 0.033;
        }
        n
    }

    #[test]
    fn a_little_wiggle_does_not_count() {
        // 4 quick back-and-forths, 300 px wide, in one second
        assert_eq!(run(|t| (800.0 + 150.0 * (t * 2.0 * std::f64::consts::TAU).sin(), 400.0), 1.0), 0);
        // the same for a bit longer but small (80 px)
        assert_eq!(run(|t| (800.0 + 40.0 * (t * 4.0 * std::f64::consts::TAU).sin(), 400.0), 3.0), 0);
    }

    #[test]
    fn normal_pointing_does_not_count() {
        // sweeping across the screen and back twice
        assert_eq!(run(|t| (200.0 + 1400.0 * (0.5 - 0.5 * (t * std::f64::consts::PI).cos()), 300.0 + 200.0 * t), 4.0), 0);
    }

    #[test]
    fn a_real_shake_counts_once() {
        // a vigorous shake: 4 swings a second, 500 px wide, for 2 seconds
        assert_eq!(run(|t| (800.0 + 250.0 * (t * 4.0 * std::f64::consts::TAU).sin(), 400.0 + 30.0 * (t * 7.0).sin()), 2.0), 1);
    }
}
