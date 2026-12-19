use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, FontFamily, RichText};

use crate::device::{Bus, DevError, HidBus, Mode, RealClock};
use crate::flasher::{FlashError, Flasher, Progress, State};
use crate::images::{FIXED, Image, STOCK};
use crate::logfile::{LogFile, log_dir};
use crate::platform;
use crate::proto::{AppVersion, SUPPORTED_VERSION};

enum Req {
    Scan,
    Install(&'static Image),
    AllowAccess,
}

enum Ev {
    Status(Result<State, FlashError>, bool),
    Progress(Progress),
    Finished(Result<AppVersion, FlashError>, Option<PathBuf>),
    Access(Result<(), String>),
}

fn worker(rx: Receiver<Req>, tx: Sender<Ev>, ctx: egui::Context) {
    let clock = RealClock::new();
    let mut bus: Option<HidBus> = None;
    let mut last: Option<(Vec<Mode>, State)> = None;
    for req in rx {
        if bus.is_none() {
            bus = HidBus::new().ok();
        }
        match (req, bus.as_mut()) {
            (Req::Scan, Some(b)) => {
                let state = match b.scan() {
                    Ok(modes) => match &last {
                        Some((m, s)) if *m == modes => Ok(s.clone()),
                        _ => {
                            let s = Flasher { bus: b, clock: &clock, log: &mut |_: &str| {}, progress: &mut |_| {} }
                                .status();
                            if let Ok(s) = &s {
                                last = Some((modes, s.clone()));
                            }
                            s
                        }
                    },
                    Err(DevError::Permission(d)) => Err(FlashError::Permission(d)),
                    Err(e) => Err(FlashError::Device(e.to_string())),
                };
                let _ = tx.send(Ev::Status(state, platform::gg_running()));
            }
            (Req::Scan, None) => {
                let _ = tx.send(Ev::Status(Err(FlashError::Device("USB access isn't available".into())), false));
            }
            (Req::Install(image), Some(b)) => {
                last = None;
                let mut log = LogFile::open(if image.patch_level.is_some() { "fix" } else { "restore" });
                let ptx = tx.clone();
                let pctx = ctx.clone();
                let result = Flasher {
                    bus: b,
                    clock: &clock,
                    log: &mut |s: &str| log.line(s),
                    progress: &mut |p| {
                        let _ = ptx.send(Ev::Progress(p));
                        pctx.request_repaint();
                    },
                }
                .install(image);
                log.line(&match &result {
                    Ok(_) => "finished".to_string(),
                    Err(e) => format!("failed: {e:?}"),
                });
                let _ = tx.send(Ev::Finished(result, log.path.clone()));
            }
            (Req::Install(_), None) => {
                let _ = tx.send(Ev::Finished(Err(FlashError::Device("USB access isn't available".into())), None));
            }
            (Req::AllowAccess, _) => {
                let r = platform::request_access();
                bus = None;
                last = None;
                let _ = tx.send(Ev::Access(r));
            }
        }
        ctx.request_repaint();
    }
}

struct Gui {
    tx: Sender<Req>,
    rx: Receiver<Ev>,
    state: Option<Result<State, FlashError>>,
    gg: bool,
    scan_pending: bool,
    last_scan: Instant,
    working: Option<(&'static Image, Option<Progress>)>,
    finished: Option<(&'static Image, Result<AppVersion, FlashError>, Option<PathBuf>)>,
    confirm_restore: bool,
    close_blocked: bool,
    access: Option<String>,
    shot: Option<(PathBuf, u32, Arc<AtomicBool>)>,
    clicks: (u32, Instant),
    logo: Option<egui::TextureHandle>,
}

const ICON_PNG: &[u8] = include_bytes!("../packaging/icon.png");
#[cfg(target_os = "macos")]
const WINDOW_ICON_PNG: &[u8] = include_bytes!("../packaging/icon-mac.png");
#[cfg(not(target_os = "macos"))]
const WINDOW_ICON_PNG: &[u8] = ICON_PNG;
const LOGO_SIZE: f32 = 58.0;

fn icon(png: &[u8]) -> Option<egui::IconData> {
    eframe::icon_data::from_png_bytes(png).ok()
}

fn logo(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let icon = icon(ICON_PNG)?;
    let image = egui::ColorImage::from_rgba_unmultiplied([icon.width as usize, icon.height as usize], &icon.rgba);
    let options = egui::TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..egui::TextureOptions::LINEAR };
    Some(ctx.load_texture("logo", image, options))
}

fn save_bmp(path: &Path, img: &egui::ColorImage) -> std::io::Result<()> {
    let [w, h] = img.resolution();
    let row = (w * 3 + 3) & !3;
    let size = 54 + row * h;
    let mut b = Vec::with_capacity(size);
    b.extend_from_slice(b"BM");
    b.extend_from_slice(&(size as u32).to_le_bytes());
    b.extend_from_slice(&[0; 4]);
    b.extend_from_slice(&54u32.to_le_bytes());
    b.extend_from_slice(&40u32.to_le_bytes());
    b.extend_from_slice(&(w as i32).to_le_bytes());
    b.extend_from_slice(&(h as i32).to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&24u16.to_le_bytes());
    b.extend_from_slice(&[0; 24]);
    for y in (0..h).rev() {
        for p in &img.pixels()[y * w..(y + 1) * w] {
            b.extend_from_slice(&[p.b(), p.g(), p.r()]);
        }
        b.resize(b.len() + row - w * 3, 0);
    }
    std::fs::write(path, b)
}

const GREEN: Color32 = Color32::from_rgb(0x2E, 0x9D, 0x4F);
const ACCENT: Color32 = Color32::from_rgb(0x25, 0x63, 0xEB);
const ZOOM: f32 = 1.3;
const PANEL_MARGIN: f32 = 12.0;
const EGG_CLICKS: u32 = 8;
const EGG_GAP: Duration = Duration::from_millis(500);
const EGG_URL: &str = "https://www.youtube.com/watch?v=wvZzSjzPofQ";
const DONATE_URL: &str = "https://www.paypal.com/donate?hosted_button_id=4ULUCCKQ2TAEQ";
const MIN_HEIGHT: f32 = 200.0;
static CLOSE_ASKED: AtomicBool = AtomicBool::new(false);

fn fonts(ctx: &egui::Context) {
    let mut f = egui::FontDefinitions::default();
    let data = |b: &'static [u8]| Arc::new(egui::FontData::from_static(b));
    f.font_data.insert("regular".into(), data(include_bytes!("../fonts/Ubuntu-Regular.ttf")));
    f.font_data.insert("medium".into(), data(include_bytes!("../fonts/Ubuntu-Medium.ttf")));
    let body = f.families.entry(FontFamily::Proportional).or_default();
    body.insert(0, "regular".into());
    let mut medium = body.clone();
    medium[0] = "medium".into();
    f.families.insert(FontFamily::Name("medium".into()), medium);
    ctx.set_fonts(f);
}

fn heading(text: &str, size: f32) -> RichText {
    RichText::new(text).size(size).family(FontFamily::Name("medium".into()))
}

fn ring(ui: &egui::Ui, r: &egui::Response, radius: f32) {
    if r.has_focus() {
        let stroke = egui::Stroke::new(3.0, ui.visuals().strong_text_color());
        ui.painter().rect_stroke(r.rect.expand(3.0), radius + 3.0, stroke, egui::StrokeKind::Outside);
    }
}

fn button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let r = ui.button(text);
    ring(ui, &r, 3.0);
    r
}

/// Sits behind everything else in the panel, so it only gets clicks on empty space.
fn background(ui: &mut egui::Ui, name: &str) -> bool {
    let mut sense = egui::Sense::click();
    sense -= egui::Sense::FOCUSABLE;
    ui.interact(ui.max_rect(), egui::Id::unique(("background", name)), sense).clicked()
}

/// Returns the logo's response: a click on it counts for the easter egg like empty space.
fn header(ui: &mut egui::Ui, logo: Option<&egui::TextureHandle>) -> Option<egui::Response> {
    ui.horizontal(|ui| {
        let r = logo.map(|logo| {
            let mut sense = egui::Sense::click();
            sense -= egui::Sense::FOCUSABLE;
            let r = ui.add(egui::Image::new((logo.id(), egui::vec2(LOGO_SIZE, LOGO_SIZE))).sense(sense));
            ui.add_space(8.0);
            r
        });
        ui.vertical(|ui| {
            ui.label(heading("Rival Fixer", 26.0));
            ui.label(RichText::new("Fixes the SteelSeries Rival 600 cursor freeze").weak());
        });
        r
    })
    .inner
}

fn focus_if_nothing_is(ui: &egui::Ui, r: &egui::Response) {
    if ui.memory(|m| m.focused().is_none()) {
        r.request_focus();
    }
}

fn status_text(state: &State) -> (String, String) {
    let found = "Rival 600 found".to_string();
    match state {
        State::App(v) if v.version == SUPPORTED_VERSION && v.patch_level.is_some() => {
            (found, format!("Firmware {} with the fix", v.text()))
        }
        State::App(v) if v.version == SUPPORTED_VERSION => {
            (found, format!("Firmware {}, the original SteelSeries version with the cursor freeze", v.text()))
        }
        State::App(v) => (
            found,
            format!("Firmware {}. Rival Fixer only works on 2.52, so update the mouse in SteelSeries GG first", v.text()),
        ),
        State::AppSilent => (found, "It isn't answering. Unplug it and plug it back in".into()),
        State::Basic => (found, "It's running its backup firmware. Fixing it puts the full firmware back, with the fix".into()),
        State::Update => ("Rival 600 found in update mode".into(), "It's ready to be fixed. Press Enter to start".into()),
        State::NotFound => ("Plug in your Rival 600".into(), "It's found automatically".into()),
    }
}

impl Gui {
    fn new(ctx: egui::Context, shot: Option<PathBuf>) -> Gui {
        ctx.set_zoom_factor(ZOOM);
        fonts(&ctx);
        let logo = logo(&ctx);
        let (tx, wrx) = channel();
        let (wtx, rx) = channel();
        std::thread::spawn(move || worker(wrx, wtx, ctx));
        Gui {
            tx,
            rx,
            state: None,
            gg: false,
            scan_pending: false,
            last_scan: Instant::now() - Duration::from_secs(10),
            working: None,
            finished: None,
            confirm_restore: false,
            close_blocked: false,
            access: None,
            shot: shot.map(|p| (p, 0, Arc::new(AtomicBool::new(false)))),
            clicks: (0, Instant::now()),
            logo,
        }
    }

    fn easter_egg(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let streak = if now.duration_since(self.clicks.1) < EGG_GAP { self.clicks.0 + 1 } else { 1 };
        self.clicks = (streak, now);
        if streak == EGG_CLICKS {
            self.clicks.0 = 0;
            ctx.open_url(egui::OpenUrl::new_tab(EGG_URL));
        }
    }

    fn start(&mut self, image: &'static Image) {
        self.finished = None;
        self.confirm_restore = false;
        self.working = Some((image, None));
        let _ = self.tx.send(Req::Install(image));
    }

    fn events(&mut self) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                Ev::Status(s, gg) => {
                    self.scan_pending = false;
                    self.last_scan = Instant::now();
                    self.state = Some(s);
                    self.gg = gg;
                }
                Ev::Progress(p) => {
                    if let Some((_, slot)) = self.working.as_mut() {
                        *slot = Some(p);
                    }
                }
                Ev::Finished(r, path) => {
                    if let Some((image, _)) = self.working.take() {
                        self.finished = Some((image, r, path));
                    }
                    self.close_blocked = false;
                    self.last_scan = Instant::now() - Duration::from_secs(10);
                }
                Ev::Access(r) => {
                    self.access = r.err();
                    self.last_scan = Instant::now() - Duration::from_secs(10);
                }
            }
        }
        if self.working.is_none() && !self.scan_pending && self.last_scan.elapsed() > Duration::from_millis(1500) {
            self.scan_pending = true;
            let _ = self.tx.send(Req::Scan);
        }
    }

    /// The window follows the height of what it shows. While an update runs or its result shows,
    /// it only grows, so the window doesn't jump around mid-update.
    fn fit_height(&self, ctx: &egui::Context, wanted: f32) {
        if self.state.is_none() {
            return;
        }
        let have = ctx.viewport_rect();
        let monitor = ctx.input(|i| i.viewport().monitor_size).map_or(f32::INFINITY, |m| m.y - 80.0);
        let wanted = wanted.ceil().min(monitor).max(MIN_HEIGHT);
        let busy = self.working.is_some() || self.finished.is_some();
        if (wanted - have.height()).abs() > 2.0 && (!busy || wanted > have.height()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(have.width(), wanted)));
        }
    }

    fn big_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
        let b = egui::Button::new(heading(text, 18.0).color(Color32::WHITE)).fill(ACCENT).corner_radius(8.0);
        let r = ui.add_sized([260.0, 46.0], b);
        ring(ui, &r, 8.0);
        r
    }

    fn working_ui(&self, ui: &mut egui::Ui) {
        let Some((image, p)) = self.working else { return };
        let title = if image.patch_level.is_some() { "Installing the fix" } else { "Putting the original firmware back" };
        ui.label(heading(title, 19.0));
        ui.add_space(12.0);
        let (text, f) = p.map_or(("Starting".to_string(), 0.0), |p| (p.text(), p.fraction()));
        ui.add(egui::ProgressBar::new(f).show_percentage());
        ui.label(text);
        ui.add_space(10.0);
        let warn = ui.visuals().warn_fg_color;
        ui.colored_label(warn, "Don't unplug the mouse until this finishes");
        if self.close_blocked {
            ui.colored_label(warn, "Wait for the update to finish before closing");
        }
    }

    fn finished_ui(&mut self, ui: &mut egui::Ui) {
        let Some((image, result, path)) = &self.finished else { return };
        let (image, mut retry, mut ok) = (*image, false, false);
        match result {
            Ok(_) => {
                let text = if image.patch_level.is_some() {
                    "Done, your mouse is fixed"
                } else {
                    "Done, the original firmware is back"
                };
                ui.label(heading(text, 19.0).color(GREEN));
                ui.add_space(6.0);
                ui.label("You can close Rival Fixer now");
                ui.add_space(12.0);
                let r = button(ui, "OK");
                focus_if_nothing_is(ui, &r);
                ok = r.clicked();
            }
            Err(e) => {
                ui.label(heading("That didn't work", 19.0).color(ui.visuals().error_fg_color));
                ui.add_space(6.0);
                ui.label(e.to_string());
                if let Some(d) = e.detail() {
                    ui.label(RichText::new(d).small().weak());
                }
                if let Some(p) = path {
                    ui.label(RichText::new(format!("Log: {}", p.display())).small().weak());
                }
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    let r = button(ui, "Try again");
                    focus_if_nothing_is(ui, &r);
                    retry = r.clicked();
                    ok = button(ui, "OK").clicked();
                });
            }
        }
        if retry {
            self.start(image);
        } else if ok {
            self.finished = None;
        }
    }

    fn idle_ui(&mut self, ui: &mut egui::Ui) {
        let mut install: Option<&'static Image> = None;
        let mut can_restore = false;
        match &self.state {
            None => {
                ui.label(heading("Looking for the mouse...", 19.0));
            }
            Some(Ok(state)) => {
                let (title, detail) = status_text(state);
                ui.label(heading(&title, 19.0));
                ui.add_space(2.0);
                ui.label(detail);
                ui.add_space(18.0);
                match state {
                    State::App(v) if v.version == SUPPORTED_VERSION && v.patch_level.is_some() => {
                        ui.label(heading("Your mouse already has the fix", 17.0).color(GREEN));
                        can_restore = true;
                    }
                    State::App(v) if v.version == SUPPORTED_VERSION => {
                        if Self::big_button(ui, "Fix my mouse").clicked() {
                            install = Some(&FIXED);
                        }
                        can_restore = true;
                    }
                    State::Basic | State::Update => {
                        let r = Self::big_button(ui, "Fix my mouse");
                        if *state == State::Update {
                            focus_if_nothing_is(ui, &r);
                        }
                        if r.clicked() {
                            install = Some(&FIXED);
                        }
                        can_restore = true;
                    }
                    _ => {}
                }
            }
            Some(Err(FlashError::Permission(_))) => {
                ui.label(heading("Rival Fixer needs permission to talk to the mouse", 17.0));
                ui.add_space(10.0);
                if platform::CAN_REQUEST_ACCESS && Self::big_button(ui, "Allow access").clicked() {
                    self.access = None;
                    let _ = self.tx.send(Req::AllowAccess);
                }
                if let Some(a) = &self.access {
                    ui.label(a);
                }
            }
            Some(Err(e)) => {
                ui.label(e.to_string());
            }
        }
        if self.gg && can_restore {
            ui.add_space(10.0);
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "SteelSeries GG is running. If the update fails, quit GG and try again",
            );
        }
        ui.add_space(16.0);
        ui.separator();
        ui.add_space(10.0);
        if can_restore {
            if self.confirm_restore {
                ui.label("Put the original SteelSeries firmware 2.52 back? The cursor freeze can come back");
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    if button(ui, "Yes, put it back").clicked() {
                        install = Some(&STOCK);
                    }
                    if button(ui, "Cancel").clicked() {
                        self.confirm_restore = false;
                    }
                });
            } else {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    if button(ui, "Put back the original firmware").clicked() {
                        self.confirm_restore = true;
                    }
                    if matches!(&self.state, Some(Ok(State::App(v))) if v.patch_level.is_some())
                        && button(ui, "Install the fix again").clicked()
                    {
                        install = Some(&FIXED);
                    }
                });
            }
            ui.add_space(12.0);
        }
        ui.label(heading("Mouse not working at all?", 14.0));
        ui.label(
            "Unplug it. Hold the left and right buttons and the button behind the wheel, plug it back in, \
             then let go. Rival Fixer finds it in update mode and can fix it from there",
        );
        if let Some(d) = log_dir() {
            ui.add_space(8.0);
            ui.label(RichText::new(format!("Logs: {}", d.display())).small().weak());
        }
        if let Some(image) = install {
            self.start(image);
        }
    }
}

impl eframe::App for Gui {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.events();
        let ctx = ui.ctx().clone();
        let mut empty_click = false;
        if ctx.input(|i| i.viewport().close_requested()) {
            CLOSE_ASKED.store(true, Ordering::SeqCst);
        }
        if ctx.input(|i| i.viewport().close_requested()) && self.working.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_blocked = true;
        }
        let footer = egui::Frame::central_panel(&ctx.global_style()).inner_margin(egui::Margin::symmetric(16, 10));
        let footer = egui::Panel::bottom("footer").frame(footer).show_separator_line(false).resizable(false).show(ui, |ui| {
            empty_click |= background(ui, "footer");
            ui.horizontal(|ui| {
                let r = ui.hyperlink_to("buy me chicken nuggies", DONATE_URL);
                ring(ui, &r, 3.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let text = format!("{} Jon Sands / Fohdeesha", crate::version());
                    let r = ui.hyperlink_to(text, "https://github.com/Fohdeesha");
                    ring(ui, &r, 3.0);
                });
            });
        });
        let mut content = 0.0;
        let frame = egui::Frame::central_panel(&ctx.global_style()).inner_margin(PANEL_MARGIN);
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            empty_click |= background(ui, "main");
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                content = egui::Frame::new().inner_margin(10.0).show(ui, |ui| {
                    empty_click |= header(ui, self.logo.as_ref()).is_some_and(|r| r.clicked());
                    ui.add_space(14.0);
                    ui.separator();
                    ui.add_space(14.0);
                    if self.working.is_some() {
                        self.working_ui(ui);
                    } else if self.finished.is_some() {
                        self.finished_ui(ui);
                    } else {
                        self.idle_ui(ui);
                    }
                })
                .response
                .rect
                .height();
            });
        });
        self.fit_height(&ctx, footer.response.rect.height() + content + 2.0 * PANEL_MARGIN);
        if empty_click {
            self.easter_egg(&ctx);
        }
        if let Some((path, frames, done)) = self.shot.as_mut() {
            *frames += 1;
            if *frames == 40 {
                let (path, done, c) = (path.clone(), done.clone(), ctx.clone());
                ctx.request_screenshot(move |img| {
                    if let Err(e) = save_bmp(&path, &img) {
                        eprintln!("screenshot: {e}");
                    }
                    done.store(true, Ordering::SeqCst);
                    c.request_repaint();
                });
            }
            if done.load(Ordering::SeqCst) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        ctx.request_repaint_after(Duration::from_millis(if self.working.is_some() { 100 } else { 500 }));
    }
}

pub fn run(shot: Option<PathBuf>) -> Result<(), String> {
    let renderers = if cfg!(target_os = "linux") {
        [eframe::Renderer::Glow, eframe::Renderer::Wgpu]
    } else {
        [eframe::Renderer::Wgpu, eframe::Renderer::Glow]
    };
    let mut errors = Vec::new();
    for renderer in renderers {
        let mut viewport = egui::ViewportBuilder::default()
            .with_title("Rival Fixer")
            .with_inner_size([620.0, 520.0])
            .with_min_inner_size([520.0, 200.0]);
        if let Some(icon) = icon(WINDOW_ICON_PNG) {
            viewport = viewport.with_icon(icon);
        }
        let options = eframe::NativeOptions { renderer, viewport, ..Default::default() };
        let shot_for_gui = shot.clone();
        match eframe::run_native(
            "Rival Fixer",
            options,
            Box::new(move |cc| Ok(Box::new(Gui::new(cc.egui_ctx.clone(), shot_for_gui)))),
        ) {
            Ok(()) => {
                if shot.is_none() && !CLOSE_ASKED.load(Ordering::SeqCst) {
                    LogFile::open("window").line(&format!("the window ended without being closed ({renderer:?})"));
                }
                return Ok(());
            }
            Err(e) => errors.push(format!("{renderer:?}: {e}")),
        }
    }
    Err(errors.join("; "))
}

#[cfg(test)]
mod tests {
    use eframe::egui::{self, Event, Modifiers, PointerButton, Pos2, RawInput, Rect};

    struct Clicked {
        empty: bool,
        button: bool,
    }

    fn click(at: impl Fn(Rect, Rect) -> Pos2) -> Clicked {
        let ctx = egui::Context::default();
        let input = |events: Vec<Event>| RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(400.0, 300.0))),
            events,
            ..Default::default()
        };
        let mut rects = (Rect::NOTHING, Rect::NOTHING);
        let mut clicked = Clicked { empty: false, button: false };
        let frame = |events: Vec<Event>, rects: &mut (Rect, Rect), clicked: &mut Clicked| {
            let _ = ctx.run_ui(input(events), |ui| {
                clicked.empty |= super::background(ui, "test");
                rects.0 = ui.label("Some text that is not empty space").rect;
                let b = ui.button("A button");
                rects.1 = b.rect;
                clicked.button |= b.clicked();
            });
        };
        frame(vec![], &mut rects, &mut clicked);
        let pos = at(rects.0, rects.1);
        let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        for events in [vec![Event::PointerMoved(pos)], vec![button(true)], vec![button(false)], vec![]] {
            frame(events, &mut rects, &mut clicked);
        }
        clicked
    }

    #[test]
    fn the_icons_load() {
        let icon = super::icon(super::ICON_PNG).expect("the embedded icon is a valid PNG");
        assert_eq!((icon.width, icon.height), (256, 256));
        let mac = super::icon(include_bytes!("../packaging/icon-mac.png")).expect("the Mac icon is a valid PNG");
        assert_eq!((mac.width, mac.height), (512, 512));
        let window = super::icon(super::WINDOW_ICON_PNG).expect("the window icon is a valid PNG");
        assert_eq!(window.width, window.height);
    }

    #[test]
    fn a_click_on_the_logo_counts_for_the_easter_egg() {
        let ctx = egui::Context::default();
        let logo = ctx.load_texture("logo", egui::ColorImage::filled([4, 4], egui::Color32::RED), Default::default());
        let input = |events: Vec<Event>| RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(400.0, 300.0))),
            events,
            ..Default::default()
        };
        let frame = |events: Vec<Event>| {
            let mut out = (Rect::NOTHING, false);
            let _ = ctx.run_ui(input(events), |ui| {
                let r = super::header(ui, Some(&logo)).expect("the logo is shown");
                out = (r.rect, r.clicked());
            });
            out
        };
        let pos = frame(vec![]).0.center();
        let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        let mut clicked = false;
        for events in [vec![Event::PointerMoved(pos)], vec![button(true)], vec![button(false)], vec![]] {
            clicked |= frame(events).1;
        }
        assert!(clicked, "a click on the logo counts");
    }

    #[test]
    fn only_clicks_on_empty_space_count_for_the_easter_egg() {
        let empty = click(|_, _| Pos2::new(350.0, 250.0));
        assert!(empty.empty, "a click on empty space counts");
        let text = click(|label, _| label.center());
        assert!(!text.empty, "a click on text doesn't count");
        let on_button = click(|_, button| button.center());
        assert!(on_button.button, "the button still gets its click");
        assert!(!on_button.empty, "a click on a button doesn't count");
    }
}
