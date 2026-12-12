//! One monotonic timeline per revision, shared by all output copies.
use super::{Duration, Instant};
use hex_toolkit::xfconf::{XfconfChannel, XfconfValue as V};

#[derive(Clone, Copy)]
pub(super) struct Expiry {
    default_ms: i32,
    allow_override: bool,
}
impl Default for Expiry {
    fn default() -> Self {
        Self {
            default_ms: 10_000,
            allow_override: true,
        }
    }
}
impl Expiry {
    pub fn read(c: &XfconfChannel) -> Self {
        let seconds = match c.cached("/expire-timeout") {
            Some(V::I32(n)) if *n >= 0 => *n,
            Some(V::U32(n)) => i32::try_from(*n).unwrap_or(i32::MAX),
            _ => 10,
        };
        Self {
            default_ms: if matches!(c.cached("/expire-timeout-enabled"), Some(V::Bool(false))) {
                0
            } else {
                seconds.saturating_mul(1000)
            },
            allow_override: !matches!(
                c.cached("/expire-timeout-allow-override"),
                Some(V::Bool(false))
            ),
        }
    }
    pub fn resolve(self, client: i32, critical: bool) -> i32 {
        if critical {
            0
        } else if client < 0 || !self.allow_override {
            self.default_ms
        } else {
            client
        }
    }
}

pub(super) struct Life {
    duration: Duration,
    started: Instant,
    hovered: bool,
    expired: bool,
}
#[derive(Debug, PartialEq)]
pub(super) enum Frame {
    Display { opacity: f64, slide: f64 },
    Close,
    AwaitRemoval,
}
impl Life {
    pub fn new(ms: i32, now: Instant) -> Self {
        Self {
            duration: Duration::from_millis(ms.max(0) as u64),
            started: now,
            hovered: false,
            expired: false,
        }
    }
    pub fn frame(
        &mut self,
        now: Instant,
        over: Option<bool>,
        opacity: f64,
        fade: bool,
        slide: bool,
    ) -> Frame {
        if self.expired {
            return Frame::AwaitRemoval;
        }
        if let Some(over) = over {
            if self.hovered && !over {
                self.started = now;
            }
            self.hovered = over;
        }
        if self.hovered {
            return Frame::Display {
                opacity: 1.,
                slide: 0.,
            };
        }
        let mut progress = 0.;
        if !self.duration.is_zero() {
            let left = self
                .duration
                .saturating_sub(now.saturating_duration_since(self.started));
            if left.is_zero() {
                self.expired = true;
                return Frame::Close;
            }
            // Keep short notifications visible for at least half their requested time.
            let span =
                (self.duration / 2).min(Duration::from_millis(if slide { 400 } else { 800 }));
            if left < span {
                progress = 1. - left.as_secs_f64() / span.as_secs_f64();
            }
        }
        Frame::Display {
            opacity: if fade {
                opacity * (1. - progress)
            } else {
                opacity
            },
            slide: if slide { progress } else { 0. },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn policy_and_revision_deadlines() {
        let mut p = Expiry::default();
        assert_eq!(p.resolve(-1, false), 10000);
        assert_eq!(p.resolve(0, false), 0);
        assert_eq!(p.resolve(350, false), 350);
        p.allow_override = false;
        assert_eq!(p.resolve(0, false), 10000);
        assert_eq!(p.resolve(350, true), 0);
        p.default_ms = 0;
        assert_eq!(p.resolve(350, false), 0);
        let now = Instant::now();
        let mut life = Life::new(1, now);
        assert_eq!(
            life.frame(now, None, 1., false, false),
            Frame::Display {
                opacity: 1.,
                slide: 0.
            }
        );
        life = Life::new(p.resolve(350, true), now);
        assert_eq!(
            life.frame(now + Duration::from_secs(3600), None, 1., true, true),
            Frame::Display {
                opacity: 1.,
                slide: 0.
            }
        );
    }
    #[test]
    fn effects_hover_exit_and_single_close() {
        let now = Instant::now();
        for (fade, slide) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut life = Life::new(100, now);
            let mut at =
                |t, over| life.frame(now + Duration::from_millis(t), Some(over), 0.8, fade, slide);
            assert_eq!(
                at(75, false),
                Frame::Display {
                    opacity: if fade { 0.4 } else { 0.8 },
                    slide: if slide { 0.5 } else { 0. }
                }
            );
            for t in [80, 140, 250] {
                assert_eq!(
                    at(t, true),
                    Frame::Display {
                        opacity: 1.,
                        slide: 0.
                    }
                );
            }
            assert_eq!(
                at(300, false),
                Frame::Display {
                    opacity: 0.8,
                    slide: 0.
                }
            );
            assert_ne!(at(399, false), Frame::Close);
            assert_eq!(at(400, false), Frame::Close);
            assert_eq!(at(401, true), Frame::AwaitRemoval);
        }
    }
}
