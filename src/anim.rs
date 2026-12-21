use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;

/// Cubic ease-out (`0..=1 -> 0..=1`), fast start with gentle settle.
pub fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// Quintic ease-out (`0..=1 -> 0..=1`), crisp Fluent 2 / GNOME entrance curve.
#[allow(dead_code)]
pub fn ease_out_quint(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(5)
}

/// Advances `current` toward `target` using frame-rate-independent exponential decay.
/// Respects Windows "Reduce animations" (`SPI_GETCLIENTAREAANIMATION`), snapping immediately when off.
/// Returns `true` if `current` is still moving and another frame should be scheduled.
pub fn step_toward(current: &mut f32, target: f32, speed: f32, dt: f32, eps: f32) -> bool {
    if !crate::system_info::animations_enabled() {
        *current = target;
        return false;
    }
    let diff = target - *current;
    if diff.abs() <= eps {
        *current = target;
        return false;
    }
    let factor = 1.0 - (-speed * dt.clamp(0.0, 0.08)).exp();
    *current += diff * factor;
    if (target - *current).abs() <= eps {
        *current = target;
        false
    } else {
        true
    }
}

/// Linearly interpolates between two Direct2D RGBA colors (`t` clamped to `0.0..=1.0`).
pub fn lerp_color(a: D2D1_COLOR_F, b: D2D1_COLOR_F, t: f32) -> D2D1_COLOR_F {
    let t = t.clamp(0.0, 1.0);
    D2D1_COLOR_F {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_easings_monotonic() {
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert!(ease_out_cubic(0.5) > 0.5);

        assert_eq!(ease_out_quint(0.0), 0.0);
        assert_eq!(ease_out_quint(1.0), 1.0);
        assert!(ease_out_quint(0.25) > ease_out_cubic(0.25));
    }

    #[test]
    fn test_step_toward_converges() {
        let mut cur = 0.0_f32;
        for _ in 0..80 {
            let moving = step_toward(&mut cur, 100.0, 18.0, 0.016, 0.2);
            if !moving {
                break;
            }
        }
        assert_eq!(cur, 100.0);
    }

    #[test]
    fn test_lerp_color() {
        let a = D2D1_COLOR_F { r: 0.0, g: 0.2, b: 0.4, a: 1.0 };
        let b = D2D1_COLOR_F { r: 1.0, g: 0.8, b: 0.6, a: 0.0 };
        let mid = lerp_color(a, b, 0.5);
        assert!((mid.r - 0.5).abs() < 1e-5);
        assert!((mid.g - 0.5).abs() < 1e-5);
        assert!((mid.b - 0.5).abs() < 1e-5);
        assert!((mid.a - 0.5).abs() < 1e-5);
    }
}
