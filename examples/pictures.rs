//! Draws the windows with made-up servers into PNG files, without a screen:
//!   cargo run --release --example pictures -- pictures
//! An optional second argument scales them (1.5 for 150%), a third one names an icon whose color
//! scheme is used. The pictures of the README and the ones to look at after a change come from here.

slint::include_modules!();

#[path = "../src/app/view.rs"]
mod view;

use crawlspace::core::appearance::palette;
use crawlspace::core::icon::{icon_style, ICONS};
use crawlspace::core::machines::{demo, Action, Link, Progress};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, PlatformError, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, ModelRc, PhysicalSize, Rgb8Pixel, VecModel, Window};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

thread_local!(static LAST: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) });

struct Paper(Instant);

impl Platform for Paper {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let w = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        LAST.with(|l| *l.borrow_mut() = Some(w.clone()));
        Ok(w)
    }
    fn duration_since_start(&self) -> Duration {
        self.0.elapsed()
    }
}

struct Shot {
    dir: PathBuf,
    scale: f32,
    seed: Option<u32>,
}

impl Shot {
    fn palette(&self, dark: bool) -> crawlspace::core::appearance::Palette {
        palette(self.seed, dark, if dark { 0x4cc2ff } else { 0x005fb8 })
    }

    fn take(&self, window: &Window, w: u32, h: u32, dark: bool, name: &str) {
        view::set_widget_accent(window, self.palette(dark).accent);
        let win = LAST.with(|l| l.borrow().clone().unwrap());
        win.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: self.scale });
        let (pw, ph) = ((w as f32 * self.scale) as u32, (h as f32 * self.scale) as u32);
        win.set_size(PhysicalSize::new(pw, ph));
        let mut px = vec![Rgb8Pixel::default(); (pw * ph) as usize];
        // (a few times: animations end, and layouts settle)
        for _ in 0..5 {
            slint::platform::update_timers_and_animations();
            win.request_redraw();
            win.draw_if_needed(|r| {
                r.render(&mut px, pw as usize);
            });
            std::thread::sleep(Duration::from_millis(60));
        }
        let path = self.dir.join(format!("{name}-{}.png", if dark { "dark" } else { "light" }));
        write_png(&path, pw, ph, &px);
        println!("{}", path.display());
    }
}

fn write_png(path: &Path, w: u32, h: u32, px: &[Rgb8Pixel]) {
    let mut e = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(path).unwrap()), w, h);
    e.set_color(png::ColorType::Rgb);
    let raw: Vec<u8> = px.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    e.write_header().unwrap().write_image_data(&raw).unwrap();
}

fn main() {
    slint::platform::set_platform(Box::new(Paper(Instant::now()))).unwrap();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = PathBuf::from(args.first().map_or("pictures", |s| s));
    std::fs::create_dir_all(&dir).unwrap();
    let scale = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(1.0);
    let shot = Shot { dir, scale, seed: args.get(2).map(|id| icon_style(id).seed) };
    // for a PC without Windows' fonts
    let icon_font = std::env::var("CRAWLSPACE_ICON_FONT").unwrap_or("Segoe Fluent Icons".into());

    let mut hosts = demo();
    hosts[1].set_note(101, Some(Progress::Busy(Action::Restart)));
    let mut broken = demo();
    broken[0].set_note(101, Some(Progress::Failed(Action::ShutDown)));
    broken[1].link = Link::Failed("The server's certificate has changed. If you installed it again, press Trust New Certificate.".into());

    for dark in [false, true] {
        for (name, page, hosts, opened, ask, width, height) in [
            ("virtual-machines", 0, &hosts, "attic/101", 0, 1040, 760),
            ("shut-down", 0, &broken, "attic/101", 1, 1040, 760),
            ("ssh-keys", 1, &hosts, "", 0, 1040, 760),
            ("connections", 2, &broken, "", 0, 1040, 760),
            ("connections-small", 2, &broken, "", 0, 780, 760),
            ("general", 3, &hosts, "", 0, 1040, 480),
            ("appearance", 4, &hosts, "", 0, 1040, 900),
            ("about", 5, &hosts, "", 0, 1040, 760),
            ("small", 0, &hosts, "attic/101", 0, 780, 480),
        ] {
            let w = MainWindow::new().unwrap();
            w.global::<Look>().set_icon_font(icon_font.as_str().into());
            view::look(&w.global::<Look>(), &shot.palette(dark), &ICONS[0]);
            w.invoke_set_scheme(dark);
            view::machines(&w.global::<Machines>(), hosts);
            w.set_connections(view::connections(hosts, |id| id == "basement" && matches!(hosts[1].link, Link::Failed(_))));
            view::appearance_lists(&w);
            view::appearance(&w, &Default::default());
            w.set_demo(true);
            w.set_version(crawlspace::VERSION.into());
            w.set_has_key(true);
            w.set_key_details("Ed25519, made 30 December 2026".into());
            w.set_ssh_user("alex".into());
            w.set_ssh_rows(ModelRc::new(VecModel::from(vec![
                SshRow { host: "attic".into(), vmid: 101, name: "media-server".into(), details: "alex@192.168.1.21".into(), state: 0, state_text: "Key works".into(), can_put: false },
                SshRow { host: "basement".into(), vmid: 102, name: "web".into(), details: "alex@192.168.1.32".into(), state: 3, state_text: "No key yet".into(), can_put: true },
            ])));
            w.set_page(page);
            w.set_opened(opened.into());
            w.set_ask(ask);
            w.show().unwrap();
            w.global::<Look>().set_window_width(width as f32);
            shot.take(w.window(), width, height, dark, name);
        }
        for (name, hosts, opened) in [("tray-panel", &hosts, "attic/101"), ("tray-panel-empty", &vec![], "")] {
            let w = PanelWindow::new().unwrap();
            w.global::<Look>().set_icon_font(icon_font.as_str().into());
            view::look(&w.global::<Look>(), &shot.palette(dark), &ICONS[0]);
            w.invoke_set_scheme(dark);
            view::machines(&w.global::<Machines>(), hosts);
            w.set_opened(opened.into());
            w.show().unwrap();
            shot.take(w.window(), 384, 560, dark, name);
        }
    }
}
