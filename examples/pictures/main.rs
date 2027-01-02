//! Runs the demo without Windows and without a screen, clicks through it, and draws its pages into
//! PNG files:
//!   cargo run --release --example pictures -- pictures
//! An optional second argument scales them (1.5 for 150%). CRAWLSPACE_ONLY=backups,storage draws
//! only those with one of these in their names. A click on something that is not there ends it with
//! an error, so this also tests the pages.

slint::include_modules!();

mod stand_in;
#[path = "../../src/app"]
mod app {
    pub use super::stand_in::*;
    pub mod ui;
    pub mod view;
}

use app::{ui, view};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{EventLoopProxy, Platform, PlatformError, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, EventLoopError, Model, ModelRc, PhysicalSize, Rgb8Pixel};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;
use std::time::Duration;

type Job = Box<dyn FnOnce() + Send>;
static WAITING: Mutex<VecDeque<Job>> = Mutex::new(VecDeque::new());

thread_local! {
    static LAST: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) };
    /// A clock that runs as fast as it is told to, in milliseconds.
    static CLOCK: Cell<u64> = const { Cell::new(0) };
}

struct Paper;
struct Proxy;

impl EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> Result<(), EventLoopError> {
        Ok(())
    }
    fn invoke_from_event_loop(&self, job: Job) -> Result<(), EventLoopError> {
        WAITING.lock().unwrap().push_back(job);
        Ok(())
    }
}

impl Platform for Paper {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let w = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        LAST.with(|l| *l.borrow_mut() = Some(w.clone()));
        Ok(w)
    }
    fn duration_since_start(&self) -> Duration {
        Duration::from_millis(CLOCK.with(|c| c.get()))
    }
    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(Proxy))
    }
}

/// Lets the app work for so many milliseconds of its clock.
fn run(ms: u64) {
    for _ in 0..ms.div_ceil(20) {
        CLOCK.with(|c| c.set(c.get() + 20));
        slint::platform::update_timers_and_animations();
        loop {
            let job = WAITING.lock().unwrap().pop_front();
            match job {
                Some(j) => j(),
                None => break,
            }
        }
    }
}

/// One click, as written in pages.txt.
enum Do {
    /// A page of the menu.
    Page(i32),
    /// A click on the first row whose key begins so.
    Open(String),
    /// A button in a row: the row's key, the button.
    Press(String, String),
    /// A button beside the title.
    Top(String),
    /// A tab by its title, also of a dataset.
    Tab(String),
    Choose(String, i32),
    Switch(String, bool),
    Type(String, String),
    /// The check box of the first row whose key begins so.
    Check(String),
    /// A button in the bar above a list.
    Bulk(String),
    /// A choice in that bar.
    BulkPick(i32, i32),
    Chip(String),
    Sort(String),
    Group,
    Find(String),
    Save,
    Back,
    Wait(u64),
    /// Types a name into the form that is open.
    Name(String),
    /// Picks the app of a new machine.
    App(i32),
    /// This text is somewhere on the page that is open.
    See(String),
    /// It is not.
    Not(String),
}

impl Do {
    /// "Press a key : the button".
    fn from(t: &str) -> Do {
        let (word, rest) = t.split_once(' ').unwrap_or((t, ""));
        let (a, b) = rest.split_once(" : ").unwrap_or((rest, ""));
        let (one, two) = (|| a.to_string(), || b.to_string());
        let number = |t: &str| t.parse().unwrap_or_else(|_| panic!("{t} is not a number"));
        match word {
            "Page" => Page(number(a)),
            "Open" => Open(one()),
            "Press" => Press(one(), two()),
            "Top" => Top(one()),
            "Tab" => Tab(one()),
            "Choose" => Choose(one(), number(b)),
            "Switch" => Switch(one(), b == "on"),
            "Type" => Type(one(), two()),
            "Check" => Check(one()),
            "Bulk" => Bulk(one()),
            "BulkPick" => BulkPick(number(a), number(b)),
            "Chip" => Chip(one()),
            "Sort" => Sort(one()),
            "Group" => Group,
            "Find" => Find(one()),
            "Save" => Save,
            "Back" => Back,
            "Wait" => Wait(number(a) as u64),
            "Name" => Name(one()),
            "App" => App(number(a)),
            "See" => See(one()),
            "Not" => Not(one()),
            _ => panic!("pages.txt: what is {t}?"),
        }
    }
}

/// Each line of pages.txt: the name, its size when it is another, and the clicks from a fresh demo.
fn pages() -> Vec<(String, (u32, u32), Vec<Do>)> {
    let text = match std::env::var("CRAWLSPACE_PAGES") {
        Ok(p) => std::fs::read_to_string(p).unwrap(),
        Err(_) => include_str!("pages.txt").to_string(),
    };
    let lines = text.lines().map(|l| l.trim()).filter(|l| !l.is_empty() && !l.starts_with('#'));
    lines
        .map(|l| {
            let mut parts = l.split(" | ");
            let head: Vec<&str> = parts.next().unwrap().split(' ').collect();
            let size = head.get(1).and_then(|s| s.split_once('x')).map_or((1120, 760), |(w, h)| (w.parse().unwrap(), h.parse().unwrap()));
            (head[0].to_string(), size, parts.map(Do::from).collect())
        })
        .collect()
}
use Do::*;

fn all<T: Clone + 'static>(m: &ModelRc<T>) -> Vec<T> {
    m.iter().collect()
}

/// The lines that are in view, and the page that they are on.
fn lines(w: &MainWindow) -> (SheetPage, Vec<SheetLine>) {
    let (g, s) = (w.global::<Sheets>(), w.global::<Shares>());
    let page = if !g.get_find().is_empty() { g.get_found() } else if g.get_open() { g.get_now() } else if !s.get_opened().is_empty() { SheetPage { title: s.get_title(), lines: g.get_part(), ..Default::default() } } else { g.get_menu() };
    let l = all(&page.lines);
    (page, l)
}

/// Everything that can be read on it.
fn text(w: &MainWindow) -> String {
    let (p, l) = lines(w);
    let (n, new) = (w.global::<Nav>(), w.global::<New>());
    let mut out: Vec<String> = [&p.title, &p.state_text, &p.note, &n.get_notice(), &new.get_message(), &new.get_made_title(), &new.get_failed(), &w.global::<People>().get_message(), &w.global::<Shares>().get_new_message()].iter().map(|t| t.to_string()).collect();
    out.extend(all(&p.buttons).iter().map(|b| b.text.to_string()));
    out.extend(all(&p.tabs).iter().map(|b| b.title.to_string()));
    for l in l {
        out.extend([&l.title, &l.sub, &l.text, &l.action, &l.other, &l.question, &l.state_text].iter().map(|t| t.to_string()));
        out.extend(all(&l.buttons).iter().map(|b| b.text.to_string()));
        out.extend(all(&l.tiles).iter().flat_map(|t| [t.title.to_string(), t.sub.to_string(), t.state_text.to_string()]));
        for r in all(&l.table.rows) {
            for c in all(&r.cells) {
                out.push(c.text.to_string());
                out.extend(all(&c.buttons).iter().map(|b| b.text.to_string()));
            }
        }
    }
    out.join("\n")
}

/// What can be clicked on it, to write the steps of pages.rs.
fn keys(w: &MainWindow) -> String {
    let (p, l) = lines(w);
    let names = |b: &ModelRc<Btn>| all(b).iter().map(|b| format!("{}{}", b.text, if b.off { " (off)" } else { "" })).collect::<Vec<_>>().join(" | ");
    let mut out = vec![format!("{} [{}] tabs {:?} save {} {}", p.title, names(&p.buttons), all(&p.tabs).iter().map(|t| t.title.to_string()).collect::<Vec<_>>(), p.save, p.note)];
    for l in l {
        out.push(format!("  {} {:?} {} = {} / {} [{} {} {}] {}", l.show, l.key, l.title, l.text, l.sub, l.action, l.other, names(&l.buttons), l.question));
        out.extend(all(&l.choices).iter().map(|c| format!("      choice {c}")).take(4));
        for r in all(&l.table.rows) {
            let cells: Vec<String> = all(&r.cells).iter().map(|c| format!("{}{}", c.text, names(&c.buttons))).collect();
            out.push(format!("      {:?} {}{}", r.key, cells.join(", "), if r.opens { " >" } else { "" }));
        }
    }
    out.join("\n")
}

/// The key of the list, and that of the row.
fn row(w: &MainWindow, begins: &str) -> Option<(String, TableRow)> {
    lines(w).1.iter().find_map(|l| Some((l.title.to_string(), all(&l.table.rows).into_iter().find(|r| r.key.starts_with(begins))?)))
}

fn click(w: &MainWindow, d: &Do) -> Result<(), String> {
    let g = w.global::<Sheets>();
    let missing = |what: &str| Err(format!("{what} is not on the page:\n{}", text(w)));
    match d {
        Page(p) => w.invoke_visit(*p),
        Open(key) => {
            let tile = || lines(w).1.iter().flat_map(|l| all(&l.tiles)).find(|t| t.key.starts_with(key.as_str())).map(|t| t.key);
            let line = || lines(w).1.iter().find(|l| l.key.starts_with(key.as_str()) && l.opens).map(|l| l.key.clone());
            match row(w, key).filter(|r| r.1.opens).map(|r| r.1.key).or_else(tile).or_else(line) {
                Some(k) => g.invoke_opened(k),
                None => return missing(key),
            }
        }
        Press(key, word) => {
            let has = |r: &TableRow| all(&r.cells).iter().any(|c| all(&c.buttons).iter().any(|b| b.text == word.as_str() && !b.off));
            let in_row = lines(w).1.iter().flat_map(|l| all(&l.table.rows)).find(|r| r.key.starts_with(key.as_str()) && has(r)).map(|r| r.key);
            let line = || lines(w).1.iter().find(|l| l.key.starts_with(key.as_str()) && !l.off && (l.action == word.as_str() || l.other == word.as_str() || l.show == 13 || all(&l.buttons).iter().any(|b| b.text == word.as_str() && !b.off))).map(|l| l.key.clone());
            match in_row.or_else(line) {
                Some(k) => g.invoke_act(k, word.as_str().into()),
                None => return missing(&format!("{word} of {key}")),
            }
        }
        Top(word) => {
            if !all(&lines(w).0.buttons).iter().any(|b| b.text == word.as_str() && !b.off) {
                return missing(word);
            }
            g.invoke_button(word.as_str().into());
        }
        Tab(t) => {
            let s = w.global::<Shares>();
            if !s.get_opened().is_empty() && !g.get_open() {
                let i = ["Access", "Snapshots and Backup", "Manage"].iter().position(|x| x == t).ok_or("no such tab")?;
                s.invoke_tabbed(i as i32);
            } else {
                let tabs = all(&lines(w).0.tabs);
                match tabs.iter().position(|x| x.title == t.as_str()) {
                    Some(i) => g.invoke_tabbed(i as i32),
                    None => return missing(t),
                }
            }
        }
        Choose(key, i) => g.invoke_picked(key.as_str().into(), *i),
        Switch(key, on) => match row(w, key) {
            Some((_, r)) => g.invoke_switched(r.key, *on),
            None => g.invoke_switched(key.as_str().into(), *on),
        },
        Type(key, t) => g.invoke_typed(key.as_str().into(), t.as_str().into()),
        Check(key) => match row(w, key).filter(|r| r.1.picks) {
            Some((list, r)) => g.invoke_check_row(list.into(), r.key, !r.picked),
            None => return missing(&format!("The check box of {key}")),
        },
        Bulk(word) => match lines(w).1.iter().find(|l| l.show == 11 && all(&l.buttons).iter().any(|b| b.text == word.as_str() && !b.off)) {
            Some(l) => g.invoke_bulk(l.text.clone(), word.as_str().into()),
            None => return missing(word),
        },
        BulkPick(which, i) => g.invoke_bulk_pick(Default::default(), *which, *i),
        Chip(t) => match lines(w).1.iter().find(|l| l.show == 10) {
            Some(l) => g.invoke_chip(l.sub.clone(), t.as_str().into()),
            None => return missing(t),
        },
        Sort(t) => match lines(w).1.iter().find(|l| l.show == 9 && !l.title.is_empty()) {
            Some(l) => g.invoke_sort(l.title.clone(), t.as_str().into()),
            None => return missing(t),
        },
        Group => match lines(w).1.iter().find(|l| l.show == 10) {
            Some(l) => g.invoke_group(l.sub.clone()),
            None => return missing("Group"),
        },
        Find(t) => {
            g.set_find(t.as_str().into());
            g.invoke_searched();
        }
        Name(t) => {
            let (n, s, p) = (w.global::<New>(), w.global::<Shares>(), w.global::<People>());
            if n.get_open() {
                n.set_name(t.as_str().into());
                n.invoke_name_edited();
            } else if p.get_form() != 0 {
                p.set_name(t.as_str().into());
                p.set_password("made up 1234".into());
            } else {
                s.set_new_name(t.as_str().into());
            }
        }
        App(i) => w.global::<New>().set_app(*i),
        Save if w.global::<New>().get_open() => w.global::<New>().invoke_create(),
        Save if w.global::<People>().get_form() != 0 => w.global::<People>().invoke_save(),
        Save if !w.global::<Shares>().get_new_name().is_empty() => w.global::<Shares>().invoke_make_dataset(),
        Save => g.invoke_save(true),
        // (the page that hears it is there only once it was drawn)
        Back => {
            let win = LAST.with(|l| l.borrow().clone().unwrap());
            win.set_size(PhysicalSize::new(1120, 760));
            win.request_redraw();
            win.draw_if_needed(|r| {
                r.render(&mut vec![Rgb8Pixel::default(); 1120 * 760], 1120);
            });
            w.invoke_press_back()
        }
        Wait(ms) => run(*ms),
        See(t) => {
            if !text(w).contains(t.as_str()) {
                return missing(t);
            }
        }
        Not(t) => {
            if text(w).contains(t.as_str()) {
                return Err(format!("{t} is on the page:\n{}", text(w)));
            }
        }
    }
    run(200);
    Ok(())
}

fn write_png(path: &Path, w: u32, h: u32, px: &[Rgb8Pixel]) {
    let mut e = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(path).unwrap()), w, h);
    e.set_color(png::ColorType::Rgb);
    let raw: Vec<u8> = px.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    e.write_header().unwrap().write_image_data(&raw).unwrap();
}

fn draw(file: &Path, (w, h): (u32, u32), scale: f32) {
    let win = LAST.with(|l| l.borrow().clone().unwrap());
    win.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: scale });
    let (pw, ph) = ((w as f32 * scale) as u32, (h as f32 * scale) as u32);
    win.set_size(PhysicalSize::new(pw, ph));
    let mut px = vec![Rgb8Pixel::default(); (pw * ph) as usize];
    // (a few times: animations end, and layouts settle)
    for _ in 0..4 {
        run(200);
        win.request_redraw();
        win.draw_if_needed(|r| {
            r.render(&mut px, pw as usize);
        });
    }
    write_png(file, pw, ph, &px);
}

fn main() {
    slint::platform::set_platform(Box::new(Paper)).unwrap();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = PathBuf::from(args.first().map_or("pictures", |s| s));
    std::fs::create_dir_all(&dir).unwrap();
    let scale = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(1.0);
    let only = std::env::var("CRAWLSPACE_ONLY").ok();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let (mut bad, mut seen) = (vec![], 0);
    let light = std::env::var("CRAWLSPACE_LIGHT").is_ok();
    for dark in [false, true].into_iter().filter(|d| !d || !light) {
        for (name, size, steps) in pages() {
            if only.as_ref().is_some_and(|o| !o.split(',').any(|o| name.contains(o))) {
                continue;
            }
            if dark && (name.starts_with("do-") || name.starts_with("first")) {
                continue;
            }
            app::theme::DARK.with(|d| d.set(dark));
            ui::stop();
            // (what the demo before it still had to do is not done in this one)
            run(30_000);
            // (the names that begin with "first" start without any server)
            ui::start(!name.starts_with("first"), true, rt.handle().clone());
            run(4000);
            let w = ui::main_window().and_then(|w| w.upgrade()).expect("the main window");
            let failed = steps.iter().enumerate().find_map(|(i, d)| click(&w, d).err().map(|why| format!("{name}, step {}: {why}", i + 1)));
            if std::env::var("CRAWLSPACE_SAY").is_ok() && !dark {
                println!("== {name}\n{}", keys(&w));
            }
            draw(&dir.join(format!("{name}-{}.png", if dark { "dark" } else { "light" })), size, scale);
            seen += 1;
            if let Some(why) = failed.filter(|_| !dark) {
                eprintln!("{why}\n");
                bad.push(name);
            }
        }
    }
    ui::stop();
    println!("{seen} pictures");
    if !bad.is_empty() {
        eprintln!("FAILED: {}", bad.join(", "));
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::ModelRc;

    #[test]
    fn lists_change_in_place() {
        let all = view::renew(&ModelRc::default(), vec![(1, 'a'), (2, 'b'), (3, 'c')], |a, b| a.0 == b.0, |_, r| r).unwrap();
        let now = |rows: Vec<(i32, char)>| {
            assert!(view::renew(&all, rows.clone(), |a, b| a.0 == b.0, |_, r| r).is_none());
            assert_eq!(all.iter().collect::<Vec<_>>(), rows);
        };
        now(vec![(1, 'a'), (3, 'x')]);
        now(vec![(5, 'n'), (3, 'x'), (1, 'a'), (6, 'm')]);
        now(vec![(1, 'a'), (6, 'm'), (5, 'n')]);
        now(vec![]);
        now(vec![(7, 'q')]);
    }
}
