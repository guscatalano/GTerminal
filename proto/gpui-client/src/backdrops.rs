//! The backgrounds the app paints from CSS alone: the Background setting's
//! presets (Aurora, Nebula, Synth grid: BG_PRESETS in main.ts) and the
//! grain some themes lay over their art (an SVG feTurbulence tile, Hermes
//! and Nous). The app's browser draws these from their CSS; here they are
//! drawn to pixels by the same rules - CSS gradients as the spec sizes and
//! interpolates them, and the SVG spec's own reference turbulence - and
//! handed to gpui as pictures.

use gpui::{Image, ImageFormat};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// A colour with straight alpha, 0-1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba(pub f32, pub f32, pub f32, pub f32);

const fn hex(c: u32) -> Rgba {
    Rgba(((c >> 16) & 0xff) as f32 / 255.0, ((c >> 8) & 0xff) as f32 / 255.0, (c & 0xff) as f32 / 255.0, 1.0)
}

const fn rgba(r: u8, g: u8, b: u8, a: f32) -> Rgba {
    Rgba(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, a)
}

/// One CSS background layer.
#[derive(Clone, Copy, Debug)]
pub enum Layer {
    /// radial-gradient(ellipse RX% RY% at X% Y%, colour, transparent STOP%)
    Ellipse { rx: f32, ry: f32, x: f32, y: f32, colour: Rgba, stop: f32 },
    /// radial-gradient(circle at X% Y%, colour, transparent STOP%): sized to
    /// the farthest corner, as CSS's default.
    Circle { x: f32, y: f32, colour: Rgba, stop: f32 },
    /// linear-gradient(ANGLEdeg, from, to)
    Linear { angle: f32, from: Rgba, to: Rgba },
}

/// The app's BG_PRESETS, top layer first as CSS lists them. The grid's
/// lines are drawn over its ground at their own pixels (see `GRID`).
pub fn preset(name: &str) -> Option<&'static [Layer]> {
    use Layer::*;
    const AURORA: &[Layer] = &[
        Ellipse { rx: 0.8, ry: 0.6, x: 0.2, y: 0.0, colour: rgba(64, 120, 255, 0.35), stop: 0.6 },
        Ellipse { rx: 0.7, ry: 0.5, x: 0.8, y: 0.2, colour: rgba(120, 64, 255, 0.3), stop: 0.6 },
        Ellipse { rx: 0.9, ry: 0.6, x: 0.5, y: 1.0, colour: rgba(0, 180, 160, 0.25), stop: 0.6 },
        Linear { angle: 160.0, from: hex(0x070b18), to: hex(0x10142a) },
    ];
    const NEBULA: &[Layer] = &[
        Circle { x: 0.25, y: 0.3, colour: rgba(190, 80, 255, 0.28), stop: 0.45 },
        Circle { x: 0.75, y: 0.65, colour: rgba(255, 80, 140, 0.2), stop: 0.5 },
        Circle { x: 0.6, y: 0.2, colour: rgba(80, 140, 255, 0.22), stop: 0.4 },
        Linear { angle: 180.0, from: hex(0x0a0714), to: hex(0x140b22) },
    ];
    const GRID_GROUND: &[Layer] = &[Linear { angle: 180.0, from: hex(0x060913), to: hex(0x0b1120) }];
    match name {
        "aurora" => Some(AURORA),
        "nebula" => Some(NEBULA),
        "grid" => Some(GRID_GROUND),
        _ => None,
    }
}

/// The Synth grid's lines: rgba(90,140,255,0.12), 1px every 42px, across
/// from the bottom (0deg) and down from the left (90deg).
pub const GRID: (Rgba, f32, f32) = (rgba(90, 140, 255, 0.12), 1.0, 42.0);

/// Where the grid's lines fall in a box of w x h: (vertical x's,
/// horizontal y's), each a 1px band's start.
pub fn grid_lines(w: f32, h: f32) -> (Vec<f32>, Vec<f32>) {
    let step = GRID.2;
    let xs = (0..).map(|k| k as f32 * step).take_while(|x| *x < w).collect();
    let ys = (0..).map(|k| h - GRID.1 - k as f32 * step).take_while(|y| *y > -GRID.1).collect();
    (xs, ys)
}

/// A layer's colour at (px, py) in a w x h box, straight alpha.
pub fn sample(layer: &Layer, px: f32, py: f32, w: f32, h: f32) -> Rgba {
    // CSS interpolates in premultiplied colour: towards transparent the
    // colour keeps its hue and loses only alpha.
    let fade = |c: Rgba, t: f32, stop: f32| {
        let s = if stop <= 0.0 { 1.0 } else { (t / stop).clamp(0.0, 1.0) };
        Rgba(c.0, c.1, c.2, c.3 * (1.0 - s))
    };
    match *layer {
        Layer::Ellipse { rx, ry, x, y, colour, stop } => {
            let (dx, dy) = ((px - x * w) / (rx * w), (py - y * h) / (ry * h));
            fade(colour, (dx * dx + dy * dy).sqrt(), stop)
        }
        Layer::Circle { x, y, colour, stop } => {
            let (cx, cy) = (x * w, y * h);
            let r = [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h)].iter().map(|(a, b)| ((a - cx).powi(2) + (b - cy).powi(2)).sqrt()).fold(0.0f32, f32::max);
            fade(colour, ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() / r.max(1.0), stop)
        }
        Layer::Linear { angle, from, to } => {
            // The gradient line through the centre, as long as the box's
            // corners need: CSS's angle, 0deg up, clockwise.
            let a = angle.to_radians();
            let (dx, dy) = (a.sin(), -a.cos());
            let len = (w * dx).abs() + (h * dy).abs();
            let t = (((px - w / 2.0) * dx + (py - h / 2.0) * dy) / len.max(1.0) + 0.5).clamp(0.0, 1.0);
            let pm = |c: Rgba| (c.0 * c.3, c.1 * c.3, c.2 * c.3, c.3);
            let (f, g) = (pm(from), pm(to));
            let mix = |p: f32, q: f32| p + (q - p) * t;
            let al = mix(f.3, g.3);
            if al <= 0.0 { Rgba(0.0, 0.0, 0.0, 0.0) } else { Rgba(mix(f.0, g.0) / al, mix(f.1, g.1) / al, mix(f.2, g.2) / al, al) }
        }
    }
}

/// The layers composited, bottom up, source-over: the box's colour at a
/// point.
pub fn composite(layers: &[Layer], px: f32, py: f32, w: f32, h: f32) -> Rgba {
    let mut out = Rgba(0.0, 0.0, 0.0, 0.0);
    for l in layers.iter().rev() {
        let s = sample(l, px, py, w, h);
        let a = s.3 + out.3 * (1.0 - s.3);
        if a > 0.0 {
            let ch = |src: f32, dst: f32| (src * s.3 + dst * out.3 * (1.0 - s.3)) / a;
            out = Rgba(ch(s.0, out.0), ch(s.1, out.1), ch(s.2, out.2), a);
        }
    }
    out
}

fn png(w: u32, h: u32, rgba: &[u8]) -> Option<Arc<Image>> {
    let mut bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut bytes, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().ok()?.write_image_data(rgba).ok()?;
    }
    Some(Arc::new(Image::from_bytes(ImageFormat::Png, bytes)))
}

fn cached(key: String, make: impl FnOnce() -> Option<Arc<Image>>) -> Option<Arc<Image>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<Image>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(i) = cache.lock().ok()?.get(&key) {
        return Some(i.clone());
    }
    let made = make()?;
    cache.lock().ok()?.insert(key, made.clone());
    Some(made)
}

/// A preset as a picture, for stretching over the window: its gradients
/// are sized in fractions of the box, so a stretched one is the window's.
/// Drawn at the window's shape (wide, tall) so its circles stay round.
pub fn preset_image(name: &str, aspect: f32) -> Option<Arc<Image>> {
    let layers = preset(name)?;
    // A shape bucket, so a resize does not redraw it at every step.
    let aspect = (aspect.clamp(0.4, 4.0) * 10.0).round() / 10.0;
    cached(format!("{name}@{aspect}"), || {
        let h = 360u32;
        let w = (h as f32 * aspect).round().max(1.0) as u32;
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let c = composite(layers, x as f32 + 0.5, y as f32 + 0.5, w as f32, h as f32);
                px.extend([c.0, c.1, c.2, c.3].map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8));
            }
        }
        png(w, h, &px)
    })
}

/// Where an https picture is kept once fetched: by a hash of its address,
/// with its extension (the picture's format), under the temp folder.
pub fn remote_path(url: &str) -> std::path::PathBuf {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    url.hash(&mut h);
    let ext = url.split(['?', '#']).next().unwrap_or("").rsplit('.').next().map(str::to_ascii_lowercase).filter(|e| ["png", "jpg", "jpeg", "webp", "gif", "bmp"].contains(&e.as_str())).unwrap_or_else(|| "png".into());
    std::env::temp_dir().join("gterminal-backgrounds").join(format!("{:016x}.{ext}", h.finish()))
}

static FETCHED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// An https picture: its file once fetched; until then None, with the
/// fetch started off the window's thread (once per address). A picture
/// that does not come is no picture, as a url() that fails.
pub fn remote(url: &str) -> Option<std::path::PathBuf> {
    let path = remote_path(url);
    if path.is_file() {
        return Some(path);
    }
    static ASKED: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    if !ASKED.get_or_init(Default::default).lock().ok()?.insert(url.to_string()) {
        return None;
    }
    let url = url.to_string();
    std::thread::spawn(move || {
        let got = ureq::get(&url).timeout(std::time::Duration::from_secs(20)).call().map_err(|e| e.to_string()).and_then(|r| {
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut std::io::Read::take(r.into_reader(), 32 << 20), &mut bytes).map_err(|e| e.to_string())?;
            Ok(bytes)
        });
        match got {
            Ok(bytes) if !bytes.is_empty() => {
                let _ = std::fs::create_dir_all(path.parent().unwrap_or(std::path::Path::new(".")));
                let part = path.with_extension("part");
                if std::fs::write(&part, &bytes).is_ok() && std::fs::rename(&part, &path).is_ok() {
                    crate::trace(&format!("background: fetched {url}, {} bytes", bytes.len()));
                    FETCHED.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            }
            Ok(_) => crate::trace(&format!("background: {url} was empty")),
            Err(e) => crate::trace(&format!("background: could not fetch {url}: {e}")),
        }
    });
    None
}

/// Whether a picture has come since last asked: the window then draws it.
pub fn take_fetched() -> bool {
    FETCHED.swap(false, std::sync::atomic::Ordering::SeqCst)
}

/// A theme's grain: the SVG noise tile its CSS lays over the art.
#[derive(Clone, Debug, PartialEq)]
pub struct Grain {
    /// The tile's size, in CSS pixels.
    pub size: u32,
    pub frequency: f64,
    pub octaves: u32,
    /// The grain's colour (the colour matrix's constant column) and how
    /// much of the noise's alpha shows.
    pub white: bool,
    pub alpha: f64,
}

/// The grain a theme's CSS background asks for, if any: a data: SVG with
/// feTurbulence and a colour matrix, as the app's Hermes and Nous have.
pub fn grain(bg_art: &str) -> Option<Grain> {
    let svg = bg_art.split("url(\"data:image/svg+xml,").nth(1)?.split("\")").next()?;
    let svg = svg.replace("%3C", "<").replace("%3E", ">").replace("%23", "#").replace("%22", "\"").replace("%20", " ");
    if !svg.contains("feTurbulence") || !svg.contains("fractalNoise") {
        return None;
    }
    let attr = |name: &str| svg.split(&format!("{name}='")).nth(1).and_then(|r| r.split('\'').next()).map(str::to_string);
    let size = attr("width")?.parse().ok()?;
    let frequency = attr("baseFrequency")?.split_whitespace().next()?.parse().ok()?;
    let octaves = attr("numOctaves").and_then(|o| o.parse().ok()).unwrap_or(1);
    let m: Vec<f64> = attr("values")?.split_whitespace().filter_map(|v| v.parse().ok()).collect();
    if m.len() != 20 {
        return None;
    }
    Some(Grain { size, frequency, octaves, white: m[4] >= 0.5, alpha: m[18] })
}

/// The grain's tile, drawn by the SVG spec's turbulence.
pub fn grain_image(g: &Grain) -> Option<Arc<Image>> {
    cached(format!("grain {g:?}"), || {
        let t = Turbulence::new(0);
        let n = g.size;
        let c = if g.white { 255 } else { 0 };
        let mut px = Vec::with_capacity((n * n * 4) as usize);
        for y in 0..n {
            for x in 0..n {
                let a = t.fractal(3, [x as f64, y as f64], g.frequency, g.octaves);
                let a = ((a + 1.0) / 2.0).clamp(0.0, 1.0) * g.alpha;
                px.extend([c, c, c, (a.clamp(0.0, 1.0) * 255.0).round() as u8]);
            }
        }
        png(n, n, &px)
    })
}

/// feTurbulence, as the SVG 1.1 specification's reference code computes
/// it (section 15.25): the lattice and gradients from its random numbers,
/// seed 0, no stitching.
pub struct Turbulence {
    lattice: Vec<usize>,
    gradient: Vec<Vec<[f64; 2]>>,
}

const B: usize = 0x100;
const PERLIN_N: f64 = 4096.0;

impl Turbulence {
    pub fn new(seed: i64) -> Self {
        const M: i64 = 2147483647;
        let mut s = if seed <= 0 { -(seed % (M - 1)) + 1 } else { seed.min(M - 1) };
        let mut random = || {
            let r = 16807 * (s % 127773) - 2836 * (s / 127773);
            s = if r <= 0 { r + M } else { r };
            s
        };
        let mut lattice = vec![0usize; B + B + 2];
        let mut gradient = vec![vec![[0.0f64; 2]; B + B + 2]; 4];
        for g in gradient.iter_mut() {
            for (i, slot) in lattice.iter_mut().enumerate().take(B) {
                *slot = i;
                let mut v = [0.0; 2];
                for c in v.iter_mut() {
                    *c = ((random() % (B as i64 * 2)) - B as i64) as f64 / B as f64;
                }
                let len = (v[0] * v[0] + v[1] * v[1]).sqrt();
                g[i] = [v[0] / len, v[1] / len];
            }
        }
        let mut i = B;
        loop {
            i -= 1;
            if i == 0 {
                break;
            }
            let k = lattice[i];
            let j = (random() % B as i64) as usize;
            lattice[i] = lattice[j];
            lattice[j] = k;
        }
        for i in 0..B + 2 {
            lattice[B + i] = lattice[i];
            for g in gradient.iter_mut() {
                g[B + i] = g[i];
            }
        }
        Turbulence { lattice, gradient }
    }

    fn noise2(&self, channel: usize, v: [f64; 2]) -> f64 {
        let s_curve = |t: f64| t * t * (3.0 - 2.0 * t);
        let lerp = |t: f64, a: f64, b: f64| a + t * (b - a);
        let t = v[0] + PERLIN_N;
        let bx0 = (t as i64 as usize) & 0xff;
        let bx1 = (bx0 + 1) & 0xff;
        let rx0 = t - (t as i64) as f64;
        let rx1 = rx0 - 1.0;
        let t = v[1] + PERLIN_N;
        let by0 = (t as i64 as usize) & 0xff;
        let by1 = (by0 + 1) & 0xff;
        let ry0 = t - (t as i64) as f64;
        let ry1 = ry0 - 1.0;
        let i = self.lattice[bx0];
        let j = self.lattice[bx1];
        let (b00, b10, b01, b11) = (self.lattice[i + by0], self.lattice[j + by0], self.lattice[i + by1], self.lattice[j + by1]);
        let (sx, sy) = (s_curve(rx0), s_curve(ry0));
        let g = &self.gradient[channel];
        let a = lerp(sx, rx0 * g[b00][0] + ry0 * g[b00][1], rx1 * g[b10][0] + ry0 * g[b10][1]);
        let b = lerp(sx, rx0 * g[b01][0] + ry1 * g[b01][1], rx1 * g[b11][0] + ry1 * g[b11][1]);
        lerp(sy, a, b)
    }

    /// fractalNoise's sum for one channel at a point, before the (x+1)/2.
    pub fn fractal(&self, channel: usize, p: [f64; 2], frequency: f64, octaves: u32) -> f64 {
        let mut v = [p[0] * frequency, p[1] * frequency];
        let mut ratio = 1.0;
        let mut sum = 0.0;
        for _ in 0..octaves {
            sum += self.noise2(channel, v) / ratio;
            v = [v[0] * 2.0, v[1] * 2.0];
            ratio *= 2.0;
        }
        sum
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gradients_as_css_draws_them() {
        let (w, h) = (1000.0, 500.0);
        // Linear 180deg: top is `from`, bottom is `to`.
        let l = Layer::Linear { angle: 180.0, from: hex(0x000000), to: hex(0xffffff) };
        assert!(sample(&l, 500.0, 0.0, w, h).0 < 0.01);
        assert!(sample(&l, 500.0, 500.0, w, h).0 > 0.99);
        assert!((sample(&l, 500.0, 250.0, w, h).0 - 0.5).abs() < 0.01);
        // An ellipse is its colour at its centre and gone past its stop,
        // keeping its hue as it fades.
        let e = Layer::Ellipse { rx: 0.8, ry: 0.6, x: 0.2, y: 0.0, colour: rgba(64, 120, 255, 0.35), stop: 0.6 };
        assert_eq!(sample(&e, 200.0, 0.0, w, h), rgba(64, 120, 255, 0.35));
        assert_eq!(sample(&e, 200.0 + 0.6 * 800.0, 0.0, w, h).3, 0.0);
        let mid = sample(&e, 200.0 + 0.3 * 800.0, 0.0, w, h);
        assert!((mid.3 - 0.175).abs() < 0.001 && mid.0 == 64.0 / 255.0);
        // A circle reaches its farthest corner.
        let c = Layer::Circle { x: 0.0, y: 0.0, colour: rgba(255, 0, 0, 1.0), stop: 1.0 };
        assert!(sample(&c, w, h, w, h).3 < 0.001);
        // Aurora: the ground shows where no light reaches.
        let a = composite(preset("aurora").unwrap(), 999.0, 260.0, w, h);
        assert!(a.3 > 0.999);
        assert!(preset("grid").is_some() && preset("plain").is_none());
    }

    #[test]
    fn grid_lines_from_the_bottom_and_the_left() {
        let (xs, ys) = grid_lines(100.0, 100.0);
        assert_eq!(xs, [0.0, 42.0, 84.0]);
        assert_eq!(ys, [99.0, 57.0, 15.0]);
    }

    #[test]
    fn the_grain_is_the_svgs() {
        let css = "url(\"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='180' height='180'%3E%3Cfilter id='n'%3E%3CfeTurbulence type='fractalNoise' baseFrequency='0.85' numOctaves='2'/%3E%3CfeColorMatrix values='0 0 0 0 1 0 0 0 0 1 0 0 0 0 1 0 0 0 0.05 0'/%3E%3C/filter%3E%3Crect width='180' height='180' filter='url(%23n)'/%3E%3C/svg%3E\") repeat, url(\"/backgrounds/hermes.png\") center / cover no-repeat";
        assert_eq!(grain(css), Some(Grain { size: 180, frequency: 0.85, octaves: 2, white: true, alpha: 0.05 }));
        assert_eq!(grain("url(\"/backgrounds/x.png\")"), None);
        // The noise is the spec's: bounded, varied, and the same each time.
        let t = Turbulence::new(0);
        let vals: Vec<f64> = (0..50).map(|i| t.fractal(3, [i as f64 * 3.0, 7.0], 0.85, 2)).collect();
        assert!(vals.iter().all(|v| v.abs() <= 1.5));
        assert!(vals.iter().any(|v| *v > 0.1) && vals.iter().any(|v| *v < -0.1));
        assert_eq!(vals[7], Turbulence::new(0).fractal(3, [21.0, 7.0], 0.85, 2));
    }
}
