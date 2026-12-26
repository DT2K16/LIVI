// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::Id;
use smithay::backend::renderer::element::Kind as ElementKind;
use smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement;
use smithay::backend::renderer::element::surface::{
    WaylandSurfaceRenderElement, render_elements_from_surface_tree,
};
use smithay::backend::renderer::element::texture::TextureRenderElement;
use smithay::backend::renderer::gles::element::TextureShaderElement;
use smithay::backend::renderer::gles::{
    GlesRenderer, GlesTexProgram, GlesTexture, Uniform, UniformName, UniformType,
};
use smithay::backend::renderer::sync::SyncPoint;
use smithay::backend::renderer::{Bind, Color32F, Frame, Offscreen, Renderer};
use smithay::utils::{Logical, Physical, Point, Rectangle, Transform};

use crate::state::{BTN_GAP, BTN_W, Kind, LiviState, TITLEBAR_H};

smithay::backend::renderer::element::render_elements! {
    pub LiviElement<=GlesRenderer>;
    Surface=WaylandSurfaceRenderElement<GlesRenderer>,
    Deco=MemoryRenderBufferRenderElement<GlesRenderer>,
    Shaded=TextureShaderElement,
    Blurred=TextureRenderElement<GlesTexture>,
}

const CAL_FRAG: &str = r#"
#version 100
//_DEFINES_
#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif
precision mediump float;
#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif
uniform float alpha;
varying vec2 v_coords;
uniform float u_gamma;
uniform float u_contrast;
uniform vec3 u_gain;
uniform float u_hud;
uniform vec3 u_hud_tint;
uniform vec3 u_hud_red;
uniform vec3 u_hud_warn;
uniform float u_hud_fill;
uniform vec3 u_hud_g0;
uniform vec3 u_hud_g1;
uniform vec3 u_hud_g2;
uniform vec3 u_hud_g3;
uniform vec3 u_hud_g4;
uniform vec3 u_hud_g5;
uniform float u_hud_gr;
uniform vec3 u_hud_ltext;
uniform vec3 u_hud_lfill;
uniform vec4 u_hud_label;
uniform vec3 u_hud_tone;
uniform vec4 u_hud_bands;
uniform vec2 u_hud_sat;
#if defined(DEBUG_FLAGS)
uniform float tint;
#endif
void main() {
    vec3 c = texture2D(tex, v_coords).rgb;
    c = pow(c, vec3(1.0 / u_gamma));
    c = (c - 0.5) * u_contrast + 0.5;
    c = clamp(c * u_gain, 0.0, 1.0);
    if (u_hud > 0.5) {
        float luma = dot(c, vec3(0.2126, 0.7152, 0.0722));
        float chroma = max(c.r, max(c.g, c.b)) - min(c.r, min(c.g, c.b));
        float floor_ = u_hud_tone.x;
        float ceil_ = u_hud_tone.y;
        float split = u_hud_bands.x;
        vec3 col = vec3(0.0);
        if (luma >= split) {
            float a = pow(clamp((luma - split) / (ceil_ - split), 0.0, 1.0), u_hud_tone.z);
            col = u_hud_tint * mix(u_hud_bands.w, 1.0, a);
        } else if (luma > floor_) {
            float r = (luma - floor_) / (split - floor_);
            col = u_hud_red * mix(u_hud_bands.y, u_hud_bands.z, r);
        }
        float mx = max(c.r, max(c.g, c.b));
        float route = smoothstep(u_hud_sat.x, u_hud_sat.y, chroma);
        // Ground and water are more colorful than roads and buildings, but less than the route.
        col *= 1.0 - smoothstep(u_hud_fill, u_hud_fill + 0.04, chroma) * (1.0 - route);
        // Flat ground colors from the list go black.
        float near = min(min(distance(c, u_hud_g0), distance(c, u_hud_g1)),
                         min(distance(c, u_hud_g2), distance(c, u_hud_g3)));
        near = min(near, min(distance(c, u_hud_g4), distance(c, u_hud_g5)));
        col *= smoothstep(u_hud_gr, u_hud_gr + 0.02, near);
        // Route colors: blue or cyan stays amber, yellow or orange traffic turns warn, red turns red.
        float warm = smoothstep(0.35, 0.6, c.r / max(mx, 0.001));
        float redness = 1.0 - smoothstep(0.4, 0.7, c.g / max(c.r, 0.001));
        vec3 route_color = mix(u_hud_tint, mix(u_hud_warn, u_hud_red, redness), warm);
        col = mix(col, route_color, route);
        // Route name bubbles: a light box with dark text. Colors on the line between
        // the text color and the box color are cut cleanly: the dark end goes black,
        // the light end becomes a plain amber box.
        vec3 lv = u_hud_lfill - u_hud_ltext;
        vec3 lw = c - u_hud_ltext;
        float lt = dot(lw, lv) / max(dot(lv, lv), 0.0001);
        float ld = length(lw - clamp(lt, 0.0, 1.0) * lv);
        float inlab = (1.0 - smoothstep(u_hud_label.x, u_hud_label.x + 0.02, ld))
            * step(-0.08, lt) * step(lt, 1.08) * u_hud_label.w;
        float textness = 1.0 - smoothstep(u_hud_label.y - 0.1, u_hud_label.y + 0.1, lt);
        col = mix(col, u_hud_tint * u_hud_label.z * (1.0 - textness), inlab);
        c = col;
    }
    gl_FragColor = vec4(c, 1.0) * alpha;
}
"#;

pub fn cal_program(state: &mut LiviState) -> Option<GlesTexProgram> {
    if let Some(p) = state.cal_program.clone() {
        return Some(p);
    }
    let renderer = state.renderer.as_mut()?;
    match renderer.compile_custom_texture_shader(
        CAL_FRAG,
        &[
            UniformName::new("u_gamma", UniformType::_1f),
            UniformName::new("u_contrast", UniformType::_1f),
            UniformName::new("u_gain", UniformType::_3f),
            UniformName::new("u_hud", UniformType::_1f),
            UniformName::new("u_hud_tint", UniformType::_3f),
            UniformName::new("u_hud_red", UniformType::_3f),
            UniformName::new("u_hud_warn", UniformType::_3f),
            UniformName::new("u_hud_fill", UniformType::_1f),
            UniformName::new("u_hud_g0", UniformType::_3f),
            UniformName::new("u_hud_g1", UniformType::_3f),
            UniformName::new("u_hud_g2", UniformType::_3f),
            UniformName::new("u_hud_g3", UniformType::_3f),
            UniformName::new("u_hud_g4", UniformType::_3f),
            UniformName::new("u_hud_g5", UniformType::_3f),
            UniformName::new("u_hud_gr", UniformType::_1f),
            UniformName::new("u_hud_ltext", UniformType::_3f),
            UniformName::new("u_hud_lfill", UniformType::_3f),
            UniformName::new("u_hud_label", UniformType::_4f),
            UniformName::new("u_hud_tone", UniformType::_3f),
            UniformName::new("u_hud_bands", UniformType::_4f),
            UniformName::new("u_hud_sat", UniformType::_2f),
        ],
    ) {
        Ok(p) => {
            state.cal_program = Some(p.clone());
            Some(p)
        }
        Err(e) => {
            log::error!("cal shader compile failed: {e}");
            state.cal.active = false;
            None
        }
    }
}

const BLUR_FRAG: &str = r#"
#version 100
//_DEFINES_
#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif
precision mediump float;
#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif
uniform float alpha;
varying vec2 v_coords;
uniform vec2 u_step;
uniform vec2 u_texel;
#if defined(DEBUG_FLAGS)
uniform float tint;
#endif
vec3 at(vec2 o) {
    return texture2D(tex, clamp(v_coords + o, u_texel * 0.5, 1.0 - u_texel * 0.5)).rgb;
}
void main() {
    vec3 c = at(vec2(0.0)) * 0.1964825501;
    c += (at(u_step * 1.4117647059) + at(-u_step * 1.4117647059)) * 0.2969069647;
    c += (at(u_step * 3.2941176471) + at(-u_step * 3.2941176471)) * 0.0944703979;
    c += (at(u_step * 5.1764705882) + at(-u_step * 5.1764705882)) * 0.0103813624;
    gl_FragColor = vec4(c, 1.0) * alpha;
}
"#;

const BLUR_TEXELS: i32 = 240;
const BLUR_ROUNDS: usize = 3;

pub struct BlurTex {
    sizes: Vec<(i32, i32)>,
    levels: Vec<GlesTexture>,
    across: GlesTexture,
}

impl BlurTex {
    fn new(renderer: &mut GlesRenderer, first: (i32, i32), down: i32) -> Option<Self> {
        let mut sizes = vec![first];
        let mut at = 2;
        while at < down {
            let (w, h) = sizes[sizes.len() - 1];
            sizes.push(((w + 1) / 2, (h + 1) / 2));
            at *= 2;
        }
        let mut make = |size: (i32, i32)| {
            Offscreen::<GlesTexture>::create_buffer(renderer, Fourcc::Abgr8888, size.into()).ok()
        };
        let levels = sizes.iter().map(|&s| make(s)).collect::<Option<Vec<_>>>()?;
        let across = make(sizes[sizes.len() - 1])?;
        Some(Self {
            sizes,
            levels,
            across,
        })
    }

    fn last(&self) -> (&GlesTexture, (i32, i32)) {
        let i = self.levels.len() - 1;
        (&self.levels[i], self.sizes[i])
    }
}

fn blur_program(state: &mut LiviState) -> Option<GlesTexProgram> {
    if let Some(p) = state.blur_program.clone() {
        return Some(p);
    }
    let renderer = state.renderer.as_mut()?;
    match renderer.compile_custom_texture_shader(
        BLUR_FRAG,
        &[
            UniformName::new("u_step", UniformType::_2f),
            UniformName::new("u_texel", UniformType::_2f),
        ],
    ) {
        Ok(p) => {
            state.blur_program = Some(p.clone());
            Some(p)
        }
        Err(e) => {
            log::error!("blur shader compile failed: {e}");
            state.blurs = false;
            crate::ctrl::send(state, "blurs 0\n");
            None
        }
    }
}

fn blurred(state: &mut LiviState, screen_idx: usize) -> Option<LiviElement> {
    if !state.blurs {
        return None;
    }
    let screen = &state.screens[screen_idx];
    let band = screen.blur?;
    let sx = screen.x;
    let local = |p: Point<i32, Logical>| Point::<i32, Physical>::from((p.x - sx, p.y));
    let ui = state
        .toplevels
        .iter()
        .find(|t| t.kind == Kind::Ui && t.screen_idx == screen_idx && !t.clear)?;
    let (uw, uh) = surface_size(ui.toplevel.wl_surface());
    let at = local(ui.position);
    let px = |v: f64, of: i32| (v * f64::from(of)).round() as i32;
    let rect = Rectangle::<i32, Physical>::new(
        (at.x + px(band[0], uw), at.y + px(band[1], uh)).into(),
        (px(band[2], uw), px(band[3], uh)).into(),
    );
    if rect.size.w <= 0 || rect.size.h <= 0 {
        return None;
    }
    let down = (uw / BLUR_TEXELS)
        .clamp(2, 32)
        .unsigned_abs()
        .next_power_of_two() as i32;
    let videos: Vec<usize> = state
        .video_order
        .iter()
        .rev()
        .copied()
        .filter(|&vi| {
            state
                .toplevels
                .get(vi)
                .is_some_and(|t| t.kind == Kind::Video && t.screen_idx == screen_idx && t.visible)
        })
        .collect();
    let covered = videos
        .iter()
        .filter_map(|&vi| {
            let t = &state.toplevels[vi];
            let (w, h) = surface_size(t.toplevel.wl_surface());
            let r = Rectangle::<i32, Physical>::new(local(t.position), (w, h).into());
            r.intersection(rect).map(|_| r)
        })
        .reduce(|a, b| a.merge(b))?;
    let margin = 16 * down;
    let mut grown = rect;
    grown.loc -= Point::from((margin, margin));
    grown.size += smithay::utils::Size::from((2 * margin, 2 * margin));
    let region = grown.intersection(covered)?;
    let program = blur_program(state)?;
    let clear = {
        let s = &state.screens[screen_idx];
        let c = if s.has_backdrop_color {
            s.backdrop_color
        } else {
            [0.0, 0.0, 0.0, 1.0]
        };
        Color32F::new(c[0], c[1], c[2], c[3])
    };
    let first = ((region.size.w + 1) / 2, (region.size.h + 1) / 2);
    let renderer = state.renderer.as_mut()?;
    let scale = smithay::utils::Scale::from(0.5);
    let mut elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> = Vec::new();
    for &vi in &videos {
        let t = &state.toplevels[vi];
        let p = local(t.position) - region.loc;
        elements.extend(render_elements_from_surface_tree(
            renderer,
            t.toplevel.wl_surface(),
            Point::<i32, Physical>::from((p.x / 2, p.y / 2)),
            scale,
            1.0,
            ElementKind::Unspecified,
        ));
    }
    let tex = match state.blur_tex.remove(&screen_idx) {
        Some(t) if t.sizes[0] == first && t.levels.len() == down.trailing_zeros() as usize => t,
        _ => BlurTex::new(renderer, first, down)?,
    };
    let drawn = smear(renderer, &tex, &elements, clear, &program);
    let d = f64::from(down);
    let (_, (lw, lh)) = tex.last();
    let inside = |from: i32, len: i32, of: i32| {
        let a = (f64::from(from) / d).max(0.5);
        let b = (f64::from(from + len) / d).min(f64::from(of) - 0.5);
        (a, (b - a).max(0.0))
    };
    let (src_x, src_w) = inside(rect.loc.x - region.loc.x, rect.size.w, lw);
    let (src_y, src_h) = inside(rect.loc.y - region.loc.y, rect.size.h, lh);
    let src = Rectangle::<f64, Logical>::new((src_x, src_y).into(), (src_w, src_h).into());
    let element = TextureRenderElement::from_static_texture(
        Id::new(),
        renderer.context_id(),
        rect.loc.to_f64(),
        tex.last().0.clone(),
        1,
        Transform::Normal,
        None,
        Some(src),
        Some((rect.size.w, rect.size.h).into()),
        None,
        ElementKind::Unspecified,
    );
    state.blur_tex.insert(screen_idx, tex);
    if let Err(e) = drawn {
        log::error!("blur failed: {e}");
        return None;
    }
    Some(LiviElement::Blurred(element))
}

fn smear(
    renderer: &mut GlesRenderer,
    tex: &BlurTex,
    elements: &[WaylandSurfaceRenderElement<GlesRenderer>],
    clear: Color32F,
    program: &GlesTexProgram,
) -> Result<(), Box<dyn std::error::Error>> {
    let (w, h) = tex.sizes[0];
    let mut first = tex.levels[0].clone();
    {
        let mut tracker = OutputDamageTracker::new((w, h), 0.5, Transform::Normal);
        let mut fb = Bind::<GlesTexture>::bind(renderer, &mut first)?;
        tracker.render_output(renderer, &mut fb, 0, elements, clear)?;
    }
    for i in 1..tex.levels.len() {
        let from = (&tex.levels[i - 1], tex.sizes[i - 1]);
        blit(renderer, from, (&tex.levels[i], tex.sizes[i]), None)?;
    }
    let (last, size) = tex.last();
    let texel = (1.0 / size.0 as f32, 1.0 / size.1 as f32);
    let pass = |step: (f32, f32)| {
        let uniforms = vec![Uniform::new("u_step", step), Uniform::new("u_texel", texel)];
        Some((program, uniforms))
    };
    for _ in 0..BLUR_ROUNDS {
        blit(
            renderer,
            (last, size),
            (&tex.across, size),
            pass((texel.0, 0.0)),
        )?;
        blit(
            renderer,
            (&tex.across, size),
            (last, size),
            pass((0.0, texel.1)),
        )?;
    }
    Ok(())
}

fn blit(
    renderer: &mut GlesRenderer,
    (from, (fw, fh)): (&GlesTexture, (i32, i32)),
    (to, (w, h)): (&GlesTexture, (i32, i32)),
    shader: Option<(&GlesTexProgram, Vec<Uniform<'static>>)>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (program, uniforms) = match &shader {
        Some((p, u)) => (Some(*p), u.as_slice()),
        None => (None, &[][..]),
    };
    let mut to = to.clone();
    let mut fb = Bind::<GlesTexture>::bind(renderer, &mut to)?;
    let mut frame = renderer.render(&mut fb, (w, h).into(), Transform::Normal)?;
    let full = Rectangle::<i32, Physical>::new((0, 0).into(), (w, h).into());
    frame.render_texture_from_to(
        from,
        Rectangle::<f64, smithay::utils::Buffer>::from_size((f64::from(fw), f64::from(fh)).into()),
        full,
        &[full],
        &[],
        Transform::Normal,
        1.0,
        program,
        uniforms,
    )?;
    let _ = frame.finish()?;
    Ok(())
}

pub fn surface_size(
    surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
) -> (i32, i32) {
    smithay::backend::renderer::utils::with_renderer_surface_state(surface, |s| {
        s.surface_size().map(|sz| (sz.w, sz.h)).unwrap_or((0, 0))
    })
    .unwrap_or((0, 0))
}

pub fn surface_under(
    root: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    local: Point<f64, Logical>,
) -> Option<(
    smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    Point<f64, Logical>,
)> {
    use smithay::wayland::compositor::{TraversalAction, with_surface_tree_downward};
    let found: std::cell::RefCell<Option<(_, Point<f64, Logical>)>> = std::cell::RefCell::new(None);
    with_surface_tree_downward(
        root,
        Point::<i32, Logical>::from((0, 0)),
        |_, states, offset| {
            let mut off = *offset;
            off += states
                .cached_state
                .get::<smithay::wayland::compositor::SubsurfaceCachedState>()
                .current()
                .location;
            TraversalAction::DoChildren(off)
        },
        |surface, states, offset| {
            let mut off = *offset;
            off += states
                .cached_state
                .get::<smithay::wayland::compositor::SubsurfaceCachedState>()
                .current()
                .location;
            let size = states
                .data_map
                .get::<smithay::backend::renderer::utils::RendererSurfaceStateUserData>()
                .and_then(|d| d.lock().unwrap().surface_size());
            if let Some(size) = size {
                let rect = Rectangle::<f64, Logical>::new(
                    (off.x as f64, off.y as f64).into(),
                    (size.w as f64, size.h as f64).into(),
                );
                if rect.contains(local) {
                    *found.borrow_mut() = Some((
                        surface.clone(),
                        local - Point::from((off.x as f64, off.y as f64)),
                    ));
                }
            }
        },
        |_, _, _| true,
    );
    found.into_inner()
}

fn collect_elements(state: &mut LiviState, screen_idx: usize) -> Vec<LiviElement> {
    let s = &state.screens[screen_idx];
    let (sx, sw, sh) = (s.x, s.width, s.height);
    let fullscreen = s.fullscreen;
    let role = s.role.clone();
    let renderer = state.renderer.as_mut().unwrap();
    let mut elements: Vec<LiviElement> = Vec::new();
    let scale = smithay::utils::Scale::from(1.0);

    let to_local =
        |p: Point<i32, Logical>| Point::<i32, smithay::utils::Physical>::from((p.x - sx, p.y));

    for t in state
        .toplevels
        .iter()
        .filter(|t| t.kind == Kind::Dialog && t.screen_idx == screen_idx)
    {
        elements.extend(
            render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<GlesRenderer>>(
                renderer,
                t.toplevel.wl_surface(),
                to_local(t.position),
                scale,
                1.0,
                ElementKind::Unspecified,
            )
            .into_iter()
            .map(LiviElement::Surface),
        );
    }

    if !fullscreen {
        let deco_stale = state
            .host
            .deco
            .get(&screen_idx)
            .map(|d| d.titlebar_w != sw)
            .unwrap_or(true);
        if deco_stale {
            let set = crate::deco::build(&role, sw);
            state.host.deco.insert(screen_idx, set);
        }
        let renderer = state.renderer.as_mut().unwrap();
        if let Some(set) = state.host.deco.get(&screen_idx) {
            let slot = BTN_W + BTN_GAP;
            let items: [(
                &smithay::backend::renderer::element::memory::MemoryRenderBuffer,
                Point<i32, Logical>,
            ); 5] = [
                (&set.btn_close, Point::from((sx + sw - slot, 0))),
                (&set.btn_fs, Point::from((sx + sw - 2 * slot, 0))),
                (&set.btn_min, Point::from((sx + sw - 3 * slot, 0))),
                (&set.title, Point::from((sx + 12, 0))),
                (&set.titlebar, Point::from((sx, 0))),
            ];
            for (buf, pos) in items {
                if let Ok(el) = MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    to_local(pos).to_f64(),
                    buf,
                    None,
                    None,
                    None,
                    ElementKind::Unspecified,
                ) {
                    elements.push(LiviElement::Deco(el));
                }
            }
        }
    }

    let renderer = state.renderer.as_mut().unwrap();
    for t in state
        .toplevels
        .iter()
        .filter(|t| t.kind == Kind::Ui && t.screen_idx == screen_idx && !t.clear)
    {
        elements.extend(
            render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<GlesRenderer>>(
                renderer,
                t.toplevel.wl_surface(),
                to_local(t.position),
                scale,
                1.0,
                ElementKind::Unspecified,
            )
            .into_iter()
            .map(LiviElement::Surface),
        );
    }

    elements.extend(blurred(state, screen_idx));
    let renderer = state.renderer.as_mut().unwrap();
    for &vi in state.video_order.iter().rev() {
        let Some(t) = state.toplevels.get(vi) else {
            continue;
        };
        if t.kind != Kind::Video || t.screen_idx != screen_idx || !t.visible {
            continue;
        }
        elements.extend(
            render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<GlesRenderer>>(
                renderer,
                t.toplevel.wl_surface(),
                to_local(t.position),
                scale,
                1.0,
                ElementKind::Unspecified,
            )
            .into_iter()
            .map(LiviElement::Surface),
        );
    }

    let _ = (sh, TITLEBAR_H);
    elements
}

pub struct FrameParts {
    pub elements: Vec<LiviElement>,
    pub clear: Color32F,
    pub cal: Option<GlesTexProgram>,
    pub uniforms: Vec<Uniform<'static>>,
    pub snapshot: Option<std::path::PathBuf>,
}

pub fn frame_parts(state: &mut LiviState, screen_idx: usize) -> FrameParts {
    let backdrop = {
        let s = &state.screens[screen_idx];
        if std::env::var("LIVI_DEBUG_BG").is_ok() {
            [0.55, 0.0, 0.55, 1.0]
        } else if s.has_backdrop_color {
            s.backdrop_color
        } else {
            [0.0, 0.0, 0.0, 1.0]
        }
    };
    let elements = collect_elements(state, screen_idx);
    let hud = state.hud.get();
    let user_cal = state.cal.active && !state.cal.in_lut;
    let cal = if user_cal || hud.is_some() {
        cal_program(state)
    } else {
        None
    };
    // The user's own calibration only runs here when the display has no gamma table.
    let (gamma, contrast, gain) = if user_cal {
        (state.cal.gamma, state.cal.contrast, state.cal.gain)
    } else {
        (1.0, 1.0, [1.0; 3])
    };
    let hud_on = hud.unwrap_or_default();
    let uniforms = vec![
        Uniform::new("u_gamma", gamma),
        Uniform::new("u_contrast", contrast),
        Uniform::new("u_gain", (gain[0], gain[1], gain[2])),
        Uniform::new("u_hud", if hud.is_some() { 1.0_f32 } else { 0.0 }),
        Uniform::new(
            "u_hud_tint",
            (hud_on.tint[0], hud_on.tint[1], hud_on.tint[2]),
        ),
        Uniform::new("u_hud_red", (hud_on.red[0], hud_on.red[1], hud_on.red[2])),
        Uniform::new("u_hud_warn", (hud_on.warn[0], hud_on.warn[1], hud_on.warn[2])),
        Uniform::new("u_hud_fill", hud_on.fill),
        Uniform::new("u_hud_g0", (hud_on.ground[0][0], hud_on.ground[0][1], hud_on.ground[0][2])),
        Uniform::new("u_hud_g1", (hud_on.ground[1][0], hud_on.ground[1][1], hud_on.ground[1][2])),
        Uniform::new("u_hud_g2", (hud_on.ground[2][0], hud_on.ground[2][1], hud_on.ground[2][2])),
        Uniform::new("u_hud_g3", (hud_on.ground[3][0], hud_on.ground[3][1], hud_on.ground[3][2])),
        Uniform::new("u_hud_g4", (hud_on.ground[4][0], hud_on.ground[4][1], hud_on.ground[4][2])),
        Uniform::new("u_hud_g5", (hud_on.ground[5][0], hud_on.ground[5][1], hud_on.ground[5][2])),
        Uniform::new("u_hud_gr", hud_on.ground_r),
        Uniform::new(
            "u_hud_ltext",
            (hud_on.label_text[0], hud_on.label_text[1], hud_on.label_text[2]),
        ),
        Uniform::new(
            "u_hud_lfill",
            (hud_on.label_fill[0], hud_on.label_fill[1], hud_on.label_fill[2]),
        ),
        Uniform::new(
            "u_hud_label",
            (
                hud_on.label_r,
                hud_on.label_cut,
                hud_on.label_bright,
                if hud_on.label { 1.0_f32 } else { 0.0 },
            ),
        ),
        Uniform::new("u_hud_tone", (hud_on.floor, hud_on.ceil, hud_on.curve)),
        Uniform::new(
            "u_hud_bands",
            (hud_on.split, hud_on.red_min, hud_on.red_max, hud_on.amber_min),
        ),
        Uniform::new("u_hud_sat", (hud_on.sat_lo, hud_on.sat_hi)),
    ];
    let snapshot = if cal.is_some() && hud.is_some() {
        state.hud.snapshot_due()
    } else {
        None
    };
    FrameParts {
        elements,
        clear: Color32F::new(backdrop[0], backdrop[1], backdrop[2], backdrop[3]),
        cal,
        uniforms,
        snapshot,
    }
}

pub type Damage = Option<Vec<Rectangle<i32, smithay::utils::Physical>>>;

pub fn draw<T>(
    renderer: &mut GlesRenderer,
    target: &mut T,
    tracker: &mut OutputDamageTracker,
    age: usize,
    parts: &FrameParts,
    size: (i32, i32),
    transform: Transform,
) -> Result<(SyncPoint, Damage), Box<dyn std::error::Error>>
where
    GlesRenderer: Bind<T>,
{
    if let Some(program) = parts.cal.as_ref() {
        let sync = render_calibrated(
            renderer,
            target,
            &parts.elements,
            parts.clear,
            size,
            program,
            &parts.uniforms,
            transform,
        )?;
        return Ok((sync, None));
    }
    let mut fb = renderer.bind(target)?;
    let result = tracker.render_output::<LiviElement, _>(
        renderer,
        &mut fb,
        age,
        &parts.elements,
        parts.clear,
    )?;
    Ok((result.sync, result.damage.cloned()))
}

pub fn render_screen(state: &mut LiviState, screen_idx: usize) {
    if state.drm.is_some() {
        crate::drm::render(state, screen_idx);
        return;
    }
    if state.renderer.is_none() {
        return;
    }
    let Some(w) = state.host.window_for_screen(screen_idx) else {
        return;
    };
    if !w.configured {
        return;
    }
    let (width, height) = (w.width, w.height);
    if width <= 0 || height <= 0 {
        return;
    }
    w.needs_redraw = false;

    let parts = frame_parts(state, screen_idx);
    let mut tracker = OutputDamageTracker::new((width, height), 1.0, Transform::Flipped180);

    let res = {
        let renderer = state.renderer.as_mut().unwrap();
        let hw = state
            .host
            .windows
            .iter_mut()
            .find(|(i, _)| *i == screen_idx)
            .map(|(_, w)| w)
            .unwrap();
        draw(
            renderer,
            &mut hw.egl_surface,
            &mut tracker,
            0,
            &parts,
            (width, height),
            Transform::Flipped180,
        )
    };

    match res {
        Ok((sync, _)) => {
            crate::host::request_frame(state, screen_idx);
            if let Some(w) = state.host.window_for_screen(screen_idx)
                && let Err(e) = w.egl_surface.swap_buffers(None)
            {
                log::error!("swap_buffers failed: {e}");
            }
            if state.syncobj_state.is_some() {
                let _ = sync.wait();
            }
            crate::host::send_frame_callbacks(state);
        }
        Err(e) => log::error!("render failed: {e}"),
    }
}

fn save_snapshot(
    renderer: &mut GlesRenderer,
    tex: &GlesTexture,
    size: (i32, i32),
    path: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    use smithay::backend::renderer::{ExportMem, TextureMapping};
    let (w, h) = size;
    let region = Rectangle::<i32, smithay::utils::Buffer>::from_size((w, h).into());
    let mapping = renderer.copy_texture(tex, region, Fourcc::Abgr8888)?;
    // The offscreen picture is stored upside down relative to the screen, so the
    // saved file must be flipped when the read-back is not (seen on the Pi 4).
    let bottom_up = !mapping.flipped();
    let data = renderer.map_texture(&mapping)?;
    crate::hud::write_png(path, w as u32, h as u32, data, bottom_up)?;
    Ok(())
}

fn save_filtered_snapshot(
    renderer: &mut GlesRenderer,
    tex: &GlesTexture,
    program: &GlesTexProgram,
    uniforms: &[Uniform<'static>],
    clear: Color32F,
    size: (i32, i32),
    path: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut out: GlesTexture = Offscreen::<GlesTexture>::create_buffer(
        renderer,
        Fourcc::Abgr8888,
        smithay::utils::Size::from(size),
    )?;
    let texture = TextureRenderElement::from_static_texture(
        Id::new(),
        renderer.context_id(),
        (0.0, 0.0),
        tex.clone(),
        1,
        Transform::Normal,
        None,
        None,
        None,
        None,
        ElementKind::Unspecified,
    );
    let element = LiviElement::Shaded(TextureShaderElement::new(
        texture,
        program.clone(),
        uniforms.to_vec(),
    ));
    {
        let mut tracker = OutputDamageTracker::new(size, 1.0, Transform::Normal);
        let mut fb = Bind::<GlesTexture>::bind(renderer, &mut out)?;
        tracker.render_output::<LiviElement, _>(renderer, &mut fb, 0, &[element], clear)?;
    }
    save_snapshot(renderer, &out, size, path)
}

pub fn calibrated(
    renderer: &mut GlesRenderer,
    parts: FrameParts,
    size: (i32, i32),
) -> Result<Vec<LiviElement>, Box<dyn std::error::Error>> {
    let Some(program) = parts.cal else {
        return Ok(parts.elements);
    };
    let (w, h) = size;
    let mut tex: GlesTexture = Offscreen::<GlesTexture>::create_buffer(
        renderer,
        Fourcc::Abgr8888,
        smithay::utils::Size::from((w, h)),
    )?;
    {
        let mut tracker = OutputDamageTracker::new((w, h), 1.0, Transform::Normal);
        let mut fb = Bind::<GlesTexture>::bind(renderer, &mut tex)?;
        tracker.render_output::<LiviElement, _>(
            renderer,
            &mut fb,
            0,
            &parts.elements,
            parts.clear,
        )?;
    }
    if let Some(path) = parts.snapshot.as_deref() {
        match save_snapshot(renderer, &tex, size, path) {
            Ok(()) => log::info!("hud snapshot saved to {}", path.display()),
            Err(e) => log::error!("hud snapshot failed: {e}"),
        }
        // The same picture with the filter on (without the logo box).
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("hud-frame");
        let filtered = path.with_file_name(format!("{stem}-filtered.png"));
        match save_filtered_snapshot(
            renderer,
            &tex,
            &program,
            &parts.uniforms,
            parts.clear,
            size,
            &filtered,
        ) {
            Ok(()) => log::info!("hud filtered snapshot saved to {}", filtered.display()),
            Err(e) => log::error!("hud filtered snapshot failed: {e}"),
        }
    }
    let texture = TextureRenderElement::from_static_texture(
        Id::new(),
        renderer.context_id(),
        (0.0, 0.0),
        tex,
        1,
        Transform::Normal,
        None,
        None,
        None,
        None,
        ElementKind::Unspecified,
    );
    Ok(vec![LiviElement::Shaded(TextureShaderElement::new(
        texture,
        program,
        parts.uniforms,
    ))])
}

#[allow(clippy::too_many_arguments)]
fn render_calibrated<T>(
    renderer: &mut GlesRenderer,
    target: &mut T,
    elements: &[LiviElement],
    clear: Color32F,
    size: (i32, i32),
    program: &GlesTexProgram,
    uniforms: &[Uniform<'static>],
    transform: Transform,
) -> Result<SyncPoint, Box<dyn std::error::Error>>
where
    GlesRenderer: Bind<T>,
{
    let (w, h) = size;
    let mut tex: GlesTexture = Offscreen::<GlesTexture>::create_buffer(
        renderer,
        Fourcc::Abgr8888,
        smithay::utils::Size::from((w, h)),
    )?;
    {
        let mut offscreen_tracker = OutputDamageTracker::new((w, h), 1.0, Transform::Normal);
        let mut fb = Bind::<GlesTexture>::bind(renderer, &mut tex)?;
        offscreen_tracker.render_output::<LiviElement, _>(renderer, &mut fb, 0, elements, clear)?;
    }
    let mut fb = renderer.bind(target)?;
    let mut frame = renderer.render(&mut fb, smithay::utils::Size::from((w, h)), transform)?;
    let full = Rectangle::<i32, smithay::utils::Physical>::new((0, 0).into(), (w, h).into());
    frame.render_texture_from_to(
        &tex,
        Rectangle::<f64, smithay::utils::Buffer>::new(
            (0.0, 0.0).into(),
            (w as f64, h as f64).into(),
        ),
        full,
        &[full],
        &[],
        Transform::Normal,
        1.0,
        Some(program),
        uniforms,
    )?;
    Ok(frame.finish()?)
}
