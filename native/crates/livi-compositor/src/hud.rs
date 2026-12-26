// HUD build: turns the whole picture into amber and red on black.
//
// Settings live in ~/.config/LIVI/hud.conf (override with LIVI_HUD_CONF), one
// `key=value` per line, and are re-read about once a second, so they can be
// tuned while the map is on screen.
//
// Brightness bands, from dark to bright:
//   below floor           pure black (ground, water)
//   floor .. split        dark red rising to red (buildings, small roads)
//   split .. ceil         darker amber rising to full amber (roads, names)
// Colored ground (parks, water) is more colorful than the grayish roads and
// buildings, so anything with a color strength from `fill` up to the route's
// goes black. The route and its traffic colors are the most colorful of all:
// blue or cyan stays amber, yellow or orange turns `warn`, red turns red.
// Flat ground colors are matched exactly: any part of the map that is within
// `groundr` of a color in `ground` goes black. Use the snapshot to find them.
//
// A black box with a logo is drawn over the bottom right corner (hides the
// "Google Maps" text). It is drawn after the filter, in its own colors.
//
//   enabled=1     0 shows the picture unchanged
//   tint=fb5e25   amber
//   red=ff2a1a    red
//   floor=0.20    brightness below this becomes black
//   split=        brightness where red turns to amber (default: a third of the way up)
//   ceil=0.62     brightness at or above this gets the full amber
//   curve=0.85    below 1 brightens the amber mid tones, above 1 darkens them
//   redmin=0.18   red brightness at the floor
//   redmax=0.85   red brightness at the split
//   ambermin=0.45 amber brightness at the split
//   warn=ffc83c   color of yellow or orange traffic on the route
//   fill=0.34     color strength from which ground and water turn black
//   ground=1c3752,3f4b65,004e65,002052   up to six flat colors that turn black
//                 (navy land, gray land, parks, water); "none" for no list
//   groundr=0.04  how close a color must be to count as ground (0-1 scale)
//   satlo=0.50 sathi=0.70   color strength at which a part counts as the route
//   label=1       black text on an amber box for the route name bubbles; 0 = off
//   labeltext=013e51  the dark text color inside those bubbles
//   labelfill=70ddff  the light bubble color
//   labelr=0.04   how far a color may be from the line between those two
//   labelcut=0.5  how far along that line a blurred pixel counts as text (0 to 1)
//   labelbright=0.65  brightness of the amber box (1 = same as the route)
//   logo=1        0 hides the black box and logo
//   logor=0       gap between the box and the right edge   (fraction of screen width)
//   logob=0       gap between the box and the bottom edge  (fraction of screen height)
//   logow=0.24    box width (fraction of screen width)
//   logoh=0.07    box height (fraction of screen height)
//   logoscale=0.92  logo size inside the box, 1 = as large as fits
//   snapshot=N    raising N saves the unfiltered picture to ~/hud-frame.png

use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use smithay::backend::renderer::element::memory::MemoryRenderBuffer;
use tiny_skia::{Color, FilterQuality, Pixmap, PixmapPaint, Transform as SkTransform};

/// The logo used when `~/.config/LIVI/hud-logo.png` does not exist.
const DEFAULT_LOGO: &[u8] = include_bytes!("../assets/hud-logo.png");

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hud {
    pub tint: [f32; 3],
    pub red: [f32; 3],
    pub warn: [f32; 3],
    pub fill: f32,
    pub ground: [[f32; 3]; 6],
    pub ground_count: usize,
    pub ground_r: f32,
    pub label: bool,
    pub label_text: [f32; 3],
    pub label_fill: [f32; 3],
    pub label_r: f32,
    pub label_cut: f32,
    pub label_bright: f32,
    pub floor: f32,
    pub split: f32,
    pub ceil: f32,
    pub curve: f32,
    pub red_min: f32,
    pub red_max: f32,
    pub amber_min: f32,
    pub sat_lo: f32,
    pub sat_hi: f32,
    pub logo: bool,
    pub logo_right: f32,
    pub logo_bottom: f32,
    pub logo_w: f32,
    pub logo_h: f32,
    pub logo_scale: f32,
    pub snapshot: u32,
}

impl Default for Hud {
    fn default() -> Self {
        let mut hud = Self {
            tint: rgb_of(0xfb5e25),
            red: rgb_of(0xff2a1a),
            warn: rgb_of(0xffc83c),
            fill: 0.34,
            ground: ground_of(&[0x1c3752, 0x3f4b65, 0x004e65, 0x002052]),
            ground_count: 4,
            ground_r: 0.04,
            label: true,
            label_text: rgb_of(0x013e51),
            label_fill: rgb_of(0x70ddff),
            label_r: 0.04,
            label_cut: 0.5,
            label_bright: 0.65,
            floor: 0.19,
            split: 0.0,
            ceil: 0.62,
            curve: 0.85,
            red_min: 0.18,
            red_max: 0.85,
            amber_min: 0.45,
            sat_lo: 0.50,
            sat_hi: 0.70,
            logo: true,
            logo_right: 0.0,
            logo_bottom: 0.0,
            logo_w: 0.24,
            logo_h: 0.07,
            logo_scale: 0.92,
            snapshot: 0,
        };
        hud.split = hud.floor + 0.35 * (hud.ceil - hud.floor);
        hud
    }
}

fn rgb_of(rgb: u32) -> [f32; 3] {
    [
        ((rgb >> 16) & 0xff) as f32 / 255.0,
        ((rgb >> 8) & 0xff) as f32 / 255.0,
        (rgb & 0xff) as f32 / 255.0,
    ]
}

fn ground_of(colors: &[u32]) -> [[f32; 3]; 6] {
    // Unused slots sit far outside the 0-1 color range so they never match.
    let mut out = [[-10.0; 3]; 6];
    for (slot, rgb) in out.iter_mut().zip(colors) {
        *slot = rgb_of(*rgb);
    }
    out
}

fn hex(value: &str) -> Option<[f32; 3]> {
    let digits = value.trim_start_matches('#');
    if digits.len() != 6 {
        return None;
    }
    u32::from_str_radix(digits, 16).ok().map(rgb_of)
}

/// `None` means the effect is switched off. Unknown or broken lines are ignored.
pub fn parse(text: &str) -> Option<Hud> {
    let mut hud = Hud::default();
    let mut split: Option<f32> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        let number = value.parse::<f32>().ok().filter(|v| v.is_finite());
        let unit = |old: f32| number.map_or(old, |v| v.clamp(0.0, 1.0));
        match key {
            "enabled" if value == "0" => return None,
            "tint" => hud.tint = hex(value).unwrap_or(hud.tint),
            "red" => hud.red = hex(value).unwrap_or(hud.red),
            "warn" => hud.warn = hex(value).unwrap_or(hud.warn),
            "fill" => hud.fill = unit(hud.fill),
            "ground" => {
                let list: Vec<[f32; 3]> = value
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .filter_map(hex)
                    .take(6)
                    .collect();
                if value == "none" || !list.is_empty() {
                    hud.ground = [[-10.0; 3]; 6];
                    for (slot, rgb) in hud.ground.iter_mut().zip(&list) {
                        *slot = *rgb;
                    }
                    hud.ground_count = list.len();
                }
            }
            "groundr" => hud.ground_r = number.map_or(hud.ground_r, |v| v.clamp(0.005, 0.2)),
            "label" => hud.label = value != "0",
            "labeltext" => hud.label_text = hex(value).unwrap_or(hud.label_text),
            "labelfill" => hud.label_fill = hex(value).unwrap_or(hud.label_fill),
            "labelr" => hud.label_r = number.map_or(hud.label_r, |v| v.clamp(0.005, 0.2)),
            "labelcut" => hud.label_cut = number.map_or(hud.label_cut, |v| v.clamp(0.1, 0.9)),
            "labelbright" => hud.label_bright = number.map_or(hud.label_bright, |v| v.clamp(0.05, 1.0)),
            "floor" => hud.floor = number.map_or(hud.floor, |v| v.clamp(0.0, 0.95)),
            "split" => split = number.map(|v| v.clamp(0.0, 1.0)).or(split),
            "ceil" => hud.ceil = number.map_or(hud.ceil, |v| v.clamp(0.05, 1.0)),
            "curve" => hud.curve = number.map_or(hud.curve, |v| v.clamp(0.2, 4.0)),
            "redmin" => hud.red_min = unit(hud.red_min),
            "redmax" => hud.red_max = unit(hud.red_max),
            "ambermin" => hud.amber_min = unit(hud.amber_min),
            "satlo" => hud.sat_lo = unit(hud.sat_lo),
            "sathi" => hud.sat_hi = unit(hud.sat_hi),
            "logo" => hud.logo = value != "0",
            "logor" => hud.logo_right = unit(hud.logo_right),
            "logob" => hud.logo_bottom = unit(hud.logo_bottom),
            "logow" => hud.logo_w = number.map_or(hud.logo_w, |v| v.clamp(0.02, 1.0)),
            "logoh" => hud.logo_h = number.map_or(hud.logo_h, |v| v.clamp(0.02, 1.0)),
            "logoscale" => hud.logo_scale = number.map_or(hud.logo_scale, |v| v.clamp(0.05, 1.0)),
            "snapshot" => hud.snapshot = value.parse().unwrap_or(hud.snapshot),
            _ => {}
        }
    }
    if hud.ceil <= hud.floor {
        hud.ceil = (hud.floor + 0.05).min(1.0);
    }
    let auto = hud.floor + 0.35 * (hud.ceil - hud.floor);
    let wanted = split.unwrap_or(auto);
    hud.split = wanted.clamp(
        hud.floor + 0.005,
        (hud.ceil - 0.005).max(hud.floor + 0.005),
    );
    if hud.sat_hi <= hud.sat_lo {
        hud.sat_hi = (hud.sat_lo + 0.01).min(1.0);
    }
    Some(hud)
}

pub struct HudState {
    path: Option<PathBuf>,
    frame_path: Option<PathBuf>,
    current: Option<Hud>,
    checked: Option<Instant>,
    stamp: Option<SystemTime>,
    snap_seen: Option<u32>,
    logo_path: Option<PathBuf>,
    logo_stamp: Option<SystemTime>,
    logo_source: Option<Pixmap>,
    logo_generation: u32,
    logo_cache: Option<(LogoKey, MemoryRenderBuffer)>,
}

#[derive(Clone, Copy, PartialEq)]
struct LogoKey {
    width: u32,
    height: u32,
    scale_bits: u32,
    generation: u32,
}

impl HudState {
    pub fn new() -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let path = std::env::var_os("LIVI_HUD_CONF")
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|h| h.join(".config/LIVI/hud.conf")));
        let frame_path = std::env::var_os("LIVI_HUD_FRAME")
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|h| h.join("hud-frame.png")));
        let logo_path = std::env::var_os("LIVI_HUD_LOGO")
            .map(PathBuf::from)
            .or_else(|| home.map(|h| h.join(".config/LIVI/hud-logo.png")));
        Self {
            path,
            frame_path,
            // Without a settings file the effect is on with the defaults above.
            current: Some(Hud::default()),
            checked: None,
            stamp: None,
            snap_seen: None,
            logo_path,
            logo_stamp: None,
            logo_source: Pixmap::decode_png(DEFAULT_LOGO).ok(),
            logo_generation: 0,
            logo_cache: None,
        }
    }

    /// The settings to draw with right now, `None` when the effect is off.
    pub fn get(&mut self) -> Option<Hud> {
        if self
            .checked
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
        {
            self.checked = Some(Instant::now());
            self.reload();
        }
        self.current
    }

    /// Where to save the unfiltered picture, once each time `snapshot=` goes up.
    pub fn snapshot_due(&mut self) -> Option<PathBuf> {
        let wanted = self.current?.snapshot;
        let seen = self.snap_seen.replace(wanted)?;
        (seen != wanted).then(|| self.frame_path.clone()).flatten()
    }

    fn reload_logo(&mut self) {
        let stamp = self
            .logo_path
            .as_ref()
            .and_then(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
        if stamp == self.logo_stamp {
            return;
        }
        self.logo_stamp = stamp;
        let custom = self
            .logo_path
            .as_ref()
            .filter(|_| stamp.is_some())
            .and_then(|p| Pixmap::load_png(p).ok());
        self.logo_source = custom.or_else(|| Pixmap::decode_png(DEFAULT_LOGO).ok());
        self.logo_generation += 1;
    }

    /// The black box with the logo and where to draw it (top left, in pixels).
    pub fn logo(&mut self, size: (i32, i32)) -> Option<(&MemoryRenderBuffer, (f64, f64))> {
        let hud = self.current.filter(|h| h.logo)?;
        let (sw, sh) = size;
        let width = ((hud.logo_w * sw as f32).round() as i32).clamp(8, sw.max(8));
        let height = ((hud.logo_h * sh as f32).round() as i32).clamp(8, sh.max(8));
        let x = (sw - width - (hud.logo_right * sw as f32).round() as i32).clamp(0, (sw - width).max(0));
        let y = (sh - height - (hud.logo_bottom * sh as f32).round() as i32).clamp(0, (sh - height).max(0));
        let key = LogoKey {
            width: width as u32,
            height: height as u32,
            scale_bits: hud.logo_scale.to_bits(),
            generation: self.logo_generation,
        };
        if self.logo_cache.as_ref().map(|(k, _)| *k) != Some(key) {
            let source = self.logo_source.as_ref()?;
            let canvas = compose_logo(source, key.width, key.height, hud.logo_scale)?;
            self.logo_cache = Some((key, crate::deco::to_buffer(&canvas)));
        }
        let (_, buffer) = self.logo_cache.as_ref()?;
        Some((buffer, (f64::from(x), f64::from(y))))
    }

    fn reload(&mut self) {
        self.reload_logo();
        let Some(path) = self.path.as_ref() else {
            return;
        };
        let Ok(stamp) = std::fs::metadata(path).and_then(|m| m.modified()) else {
            if self.stamp.take().is_some() {
                self.current = Some(Hud::default());
            }
            return;
        };
        if self.stamp == Some(stamp) {
            return;
        }
        self.stamp = Some(stamp);
        if let Ok(text) = std::fs::read_to_string(path) {
            self.current = parse(&text);
            log::info!("hud settings read from {}: {:?}", path.display(), self.current);
        }
    }
}

/// A black box of `width` x `height` with the logo centered in it.
pub fn compose_logo(logo: &Pixmap, width: u32, height: u32, scale: f32) -> Option<Pixmap> {
    let mut canvas = Pixmap::new(width, height)?;
    canvas.fill(Color::BLACK);
    let fit = (width as f32 / logo.width() as f32).min(height as f32 / logo.height() as f32)
        * scale.clamp(0.05, 1.0);
    let x = (width as f32 - logo.width() as f32 * fit) / 2.0;
    let y = (height as f32 - logo.height() as f32 * fit) / 2.0;
    let paint = PixmapPaint {
        quality: FilterQuality::Bicubic,
        ..PixmapPaint::default()
    };
    canvas.draw_pixmap(
        0,
        0,
        logo.as_ref(),
        &paint,
        SkTransform::from_row(fit, 0.0, 0.0, fit, x, y),
        None,
    );
    Some(canvas)
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffff_u32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn adler32(bytes: &[u8]) -> u32 {
    let (mut a, mut b) = (1_u32, 0_u32);
    for &x in bytes {
        a = (a + u32::from(x)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// PNG bytes for tightly packed RGBA pixels (alpha dropped, stored uncompressed).
pub fn png_bytes(width: u32, height: u32, rgba: &[u8], bottom_up: bool) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    let mut raw = Vec::with_capacity((1 + 3 * w) * h);
    for y in 0..h {
        let row = if bottom_up { h - 1 - y } else { y };
        raw.push(0);
        for px in rgba[row * w * 4..(row + 1) * w * 4].chunks_exact(4) {
            raw.extend_from_slice(&px[..3]);
        }
    }
    let mut zlib = vec![0x78, 0x01];
    let mut blocks = raw.chunks(65535).peekable();
    while let Some(block) = blocks.next() {
        zlib.push(u8::from(blocks.peek().is_none()));
        zlib.extend_from_slice(&(block.len() as u16).to_le_bytes());
        zlib.extend_from_slice(&(!(block.len() as u16)).to_le_bytes());
        zlib.extend_from_slice(block);
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut header = Vec::new();
    header.extend_from_slice(&width.to_be_bytes());
    header.extend_from_slice(&height.to_be_bytes());
    header.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut png, b"IHDR", &header);
    chunk(&mut png, b"IDAT", &zlib);
    chunk(&mut png, b"IEND", &[]);
    png
}

pub fn write_png(
    path: &std::path::Path,
    width: u32,
    height: u32,
    rgba: &[u8],
    bottom_up: bool,
) -> std::io::Result<()> {
    if rgba.len() < (width as usize) * (height as usize) * 4 {
        return Err(std::io::Error::other("picture data is too short"));
    }
    let tmp = path.with_extension("png.tmp");
    let mut file = std::fs::File::create(&tmp)?;
    file.write_all(&png_bytes(width, height, rgba, bottom_up))?;
    file.sync_all()?;
    std::fs::rename(tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_file_text_gives_the_defaults() {
        assert_eq!(parse(""), Some(Hud::default()));
    }

    #[test]
    fn values_are_read_and_bad_ones_ignored() {
        let hud = parse("tint=#ff0000\nfloor=0.3\nceil=abc\nnonsense\n# floor=0.9\n").unwrap();
        assert_eq!(hud.tint, [1.0, 0.0, 0.0]);
        assert_eq!(hud.floor, 0.3);
        assert_eq!(hud.ceil, Hud::default().ceil);
    }

    #[test]
    fn enabled_zero_switches_it_off() {
        assert_eq!(parse("floor=0.3\nenabled=0\n"), None);
    }

    #[test]
    fn the_bands_always_stay_in_order() {
        for text in ["floor=0.9\nceil=0.5\n", "split=0.99\n", "floor=0.5\nsplit=0.1\n", "split=0\n"] {
            let hud = parse(text).unwrap();
            assert!(hud.floor < hud.split && hud.split < hud.ceil, "{text}: {hud:?}");
        }
    }

    #[test]
    fn the_split_follows_the_floor_unless_set() {
        let a = parse("floor=0.2\nceil=0.6\n").unwrap();
        let b = parse("floor=0.3\nceil=0.6\n").unwrap();
        assert!(b.split > a.split);
        assert_eq!(parse("split=0.4\n").unwrap().split, 0.4);
    }

    #[test]
    fn the_default_tint_is_the_amber() {
        let t = Hud::default().tint;
        assert!((t[0] - 251.0 / 255.0).abs() < 1e-6 && (t[1] - 94.0 / 255.0).abs() < 1e-6);
    }

    #[test]
    fn fill_and_warn_can_be_set() {
        let hud = parse("fill=0.4\nwarn=#00ff00\n").unwrap();
        assert_eq!(hud.fill, 0.4);
        assert_eq!(hud.warn, [0.0, 1.0, 0.0]);
        assert_eq!(Hud::default().fill, 0.34);
        assert!(Hud::default().fill < Hud::default().sat_lo);
    }

    #[test]
    fn the_ground_list_has_defaults_and_can_be_replaced() {
        let d = Hud::default();
        assert_eq!(d.ground_count, 4);
        assert_eq!(d.ground[0], rgb_of(0x1c3752));
        assert_eq!(d.ground[5], [-10.0; 3]);
        let hud = parse("ground=ff0000, 00ff00,zzz,0000ff\ngroundr=0.1\n").unwrap();
        assert_eq!(hud.ground_count, 3);
        assert_eq!(hud.ground[2], [0.0, 0.0, 1.0]);
        assert_eq!(hud.ground[3], [-10.0; 3]);
        assert_eq!(hud.ground_r, 0.1);
        assert_eq!(parse("ground=none\n").unwrap().ground_count, 0);
        // A broken list leaves the defaults alone.
        assert_eq!(parse("ground=nonsense\n").unwrap().ground_count, 4);
        // More than six colors: the first six count.
        let many = parse("ground=000001,000002,000003,000004,000005,000006,000007\n").unwrap();
        assert_eq!(many.ground_count, 6);
    }

    #[test]
    fn the_label_rule_has_defaults_and_can_be_tuned() {
        let d = Hud::default();
        assert!(d.label);
        assert_eq!(d.label_text, rgb_of(0x013e51));
        assert_eq!(d.label_fill, rgb_of(0x70ddff));
        let hud = parse("label=0\nlabeltext=#000000\nlabelfill=ffffff\nlabelr=0.1\nlabelcut=0.7\nlabelbright=0.9\n").unwrap();
        assert!(!hud.label);
        assert_eq!((hud.label_text, hud.label_fill), ([0.0; 3], [1.0; 3]));
        assert_eq!((hud.label_r, hud.label_cut, hud.label_bright), (0.1, 0.7, 0.9));
        // Values outside the useful range are held inside it.
        let wild = parse("labelcut=5\nlabelbright=0\n").unwrap();
        assert_eq!((wild.label_cut, wild.label_bright), (0.9, 0.05));
    }

    #[test]
    fn the_logo_box_can_be_moved_and_sized() {
        let hud = parse("logo=0\nlogor=0.02\nlogob=0.03\nlogow=0.3\nlogoh=0.1\nlogoscale=0.5\n").unwrap();
        assert!(!hud.logo);
        assert_eq!((hud.logo_right, hud.logo_bottom), (0.02, 0.03));
        assert_eq!((hud.logo_w, hud.logo_h, hud.logo_scale), (0.3, 0.1, 0.5));
        assert!(Hud::default().logo);
    }

    #[test]
    fn the_built_in_logo_decodes() {
        let logo = Pixmap::decode_png(DEFAULT_LOGO).unwrap();
        assert_eq!((logo.width(), logo.height()), (1920, 223));
    }

    #[test]
    fn the_logo_box_is_black_with_the_logo_centered() {
        let mut logo = Pixmap::new(40, 10).unwrap();
        logo.fill(Color::from_rgba8(255, 100, 0, 255));
        let canvas = compose_logo(&logo, 200, 100, 1.0).unwrap();
        let at = |x: u32, y: u32| canvas.pixel(x, y).unwrap();
        // 40x10 fitted into 200x100 gives 200x50, centered: rows 25..75.
        assert_eq!((at(5, 5).red(), at(5, 5).green(), at(5, 5).alpha()), (0, 0, 255));
        assert_eq!(at(100, 50).red(), 255);
        assert_eq!(at(100, 90).red(), 0);
        let smaller = compose_logo(&logo, 200, 100, 0.5).unwrap();
        assert_eq!(smaller.pixel(10, 50).unwrap().red(), 0);
        assert_eq!(smaller.pixel(100, 50).unwrap().red(), 255);
    }

    #[test]
    fn a_snapshot_is_taken_once_per_increase_and_not_at_start() {
        let mut state = HudState::new();
        state.frame_path = Some(PathBuf::from("/tmp/frame.png"));
        state.current = parse("snapshot=3\n");
        assert_eq!(state.snapshot_due(), None);
        assert_eq!(state.snapshot_due(), None);
        state.current = parse("snapshot=4\n");
        assert_eq!(state.snapshot_due(), Some(PathBuf::from("/tmp/frame.png")));
        assert_eq!(state.snapshot_due(), None);
    }

    #[test]
    fn png_output_has_valid_structure() {
        let rgba: Vec<u8> = (0..4 * 3 * 2).map(|i| i as u8).collect();
        let png = png_bytes(3, 2, &rgba, false);
        assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
        let mut at = 8;
        let mut kinds = Vec::new();
        while at < png.len() {
            let len = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
            let body = &png[at + 4..at + 8 + len];
            let crc = u32::from_be_bytes(png[at + 8 + len..at + 12 + len].try_into().unwrap());
            assert_eq!(crc32(body), crc);
            kinds.push(String::from_utf8_lossy(&body[..4]).to_string());
            at += 12 + len;
        }
        assert_eq!(kinds, ["IHDR", "IDAT", "IEND"]);
    }

    #[test]
    fn checksums_match_known_values() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        assert_eq!(adler32(b"Wikipedia"), 0x11e6_0398);
    }
}
