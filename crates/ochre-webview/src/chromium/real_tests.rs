//! The whole path with a real Chromium and pages on the loopback. They need one: the one named
//! by `OCHRE_CHROMIUM_BIN` or one on `PATH`; without it they say so and pass.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::*;
use crate::{Bounds, Button, Input, KeyStroke, Mods, PageAsks, Sandbox, ViewEvent};

type Answer = (u16, String, String);
type Asked = Arc<Mutex<Vec<String>>>;

/// Serves `pages` by path and remembers what was asked for.
fn serve(pages: &[(&str, &str)]) -> (u16, Asked) {
    let pages: HashMap<String, String> = pages
        .iter()
        .map(|(path, body)| (path.to_string(), body.to_string()))
        .collect();
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = listener.local_addr().expect("address").port();
    let asked = Asked::default();
    let kept = asked.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (pages, kept) = (pages.clone(), kept.clone());
            std::thread::spawn(move || answer(stream, &pages, &kept));
        }
    });
    (port, asked)
}

fn answer(mut stream: TcpStream, pages: &HashMap<String, String>, asked: &Asked) {
    let mut lines = BufReader::new(stream.try_clone().expect("clone")).lines();
    let Some(Ok(first)) = lines.next() else {
        return;
    };
    let head: Vec<String> = lines
        .map_while(Result::ok)
        .take_while(|l| !l.is_empty())
        .collect();
    let path = first.split(' ').nth(1).unwrap_or_default().to_owned();
    locked(asked).push(path.clone());
    let signed = head
        .iter()
        .any(|h| h.eq_ignore_ascii_case("authorization: Basic dTpw"));
    let (status, extra, body): Answer = match pages.get(&path) {
        _ if path == "/secret" && !signed => (
            401,
            "WWW-Authenticate: Basic realm=\"Staging area\"\r\n".into(),
            String::new(),
        ),
        Some(file) if path.ends_with(".bin") => (
            200,
            "Content-Type: application/octet-stream\r\nContent-Disposition: attachment\r\n".into(),
            file.clone(),
        ),
        Some(page) => (200, "Content-Type: text/html\r\n".into(), page.clone()),
        None => (404, String::new(), String::new()),
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status} X\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

/// A SOCKS5 proxy that takes every name to one local server and remembers the names.
fn proxy(to: u16) -> (u16, Asked) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = listener.local_addr().expect("address").port();
    let asked = Asked::default();
    let kept = asked.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let kept = kept.clone();
            std::thread::spawn(move || carry(stream, to, &kept));
        }
    });
    (port, asked)
}

fn carry(mut from: TcpStream, to: u16, asked: &Asked) -> Option<()> {
    let mut read = |n: usize| {
        let mut bytes = vec![0; n];
        from.read_exact(&mut bytes).ok().map(|()| bytes)
    };
    let methods = read(2)?[1];
    read(methods.into())?;
    from.write_all(&[5, 0]).ok()?;
    let mut read = |n: usize| {
        let mut bytes = vec![0; n];
        from.read_exact(&mut bytes).ok().map(|()| bytes)
    };
    let kind = read(4)?[3];
    let name = match kind {
        1 => read(4)?
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join("."),
        3 => {
            let n = read(1)?[0];
            String::from_utf8(read(n.into())?).ok()?
        }
        _ => return None,
    };
    let port = read(2)?;
    let port = u16::from_be_bytes([port[0], port[1]]);
    locked(asked).push(format!("{name}:{port}"));
    // Only the page's own name leads anywhere, as Ochre's proxy refuses private addresses.
    if name != "page.test" {
        let _ = from.write_all(&[5, 2, 0, 1, 0, 0, 0, 0, 0, 0]);
        return None;
    }
    from.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).ok()?;
    let mut upstream = TcpStream::connect(("127.0.0.1", to)).ok()?;
    let (mut a, mut b) = (from.try_clone().ok()?, upstream.try_clone().ok()?);
    std::thread::spawn(move || std::io::copy(&mut a, &mut b));
    std::io::copy(&mut upstream, &mut from).ok()?;
    Some(())
}

type Picture = (u32, u32, Vec<u8>);

struct Bench {
    factory: ChromiumFactory,
    view: Box<dyn View>,
    events: Rc<RefCell<Vec<ViewEvent>>>,
    picture: Arc<Mutex<Option<Picture>>>,
    pictures: Arc<Mutex<u32>>,
    dir: tempfile::TempDir,
}

/// A page in a browser of its own, or none where there is no browser.
fn bench(spec: ViewSpec) -> Option<Bench> {
    let named = std::env::var_os("OCHRE_CHROMIUM_BIN");
    let path = std::env::var_os("PATH");
    if find::browser(named.as_deref(), path.as_deref(), "/none".as_ref()).is_none() {
        eprintln!("skipped: no Chromium here (OCHRE_CHROMIUM_BIN)");
        return None;
    }
    // Chromium waits for the disk at its start; memory keeps a busy one out of the test.
    let dir = tempfile::tempdir_in("/dev/shm")
        .or_else(|_| tempfile::tempdir())
        .expect("dir");
    let mut factory = ChromiumFactory::new(dir.path().to_owned(), Arc::new(|| {}));
    Rc::get_mut(&mut factory.0).expect("alone").saves = dir.path().join("saved");
    let events: Rc<RefCell<Vec<ViewEvent>>> = Rc::default();
    let sink: EventSink = {
        let events = events.clone();
        Rc::new(move |event| events.borrow_mut().push(event))
    };
    let view = factory
        .create(ViewSpec { zoom: 1.0, ..spec }, sink)
        .expect("a view");
    let (picture, pictures): (Arc<Mutex<Option<Picture>>>, Arc<Mutex<u32>>) = Default::default();
    let (kept, count) = (picture.clone(), pictures.clone());
    view.paint_to(Arc::new(move |w, h, rgba| {
        *locked(&count) += 1;
        locked(&kept)
            .replace((w, h, rgba))
            .map_or_else(Vec::new, |(_, _, old)| old)
    }));
    Some(Bench {
        factory,
        view,
        events,
        picture,
        pictures,
        dir,
    })
}

fn at(url: String) -> ViewSpec {
    ViewSpec {
        url: Some(url),
        ..ViewSpec::default()
    }
}

impl Bench {
    fn until<T>(&self, what: &str, mut look: impl FnMut(&Self) -> Option<T>) -> T {
        let end = Instant::now() + Duration::from_secs(30);
        while Instant::now() < end {
            self.factory.pump();
            if let Some(found) = look(self) {
                return found;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let size = locked(&self.picture).as_ref().map(|(w, h, _)| (*w, *h));
        panic!(
            "{what} never came; {size:?}, events: {:?}",
            self.events.borrow()
        );
    }

    fn rest(&self, time: Duration) {
        let end = Instant::now() + time;
        while Instant::now() < end {
            self.factory.pump();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Takes the first event `pick` wants, with those before it.
    fn event<T>(&self, what: &str, mut pick: impl FnMut(&ViewEvent) -> Option<T>) -> T {
        self.until(what, |b| {
            let mut events = b.events.borrow_mut();
            let (i, found) = events
                .iter()
                .enumerate()
                .find_map(|(i, e)| pick(e).map(|f| (i, f)))?;
            events.drain(..=i);
            Some(found)
        })
    }

    fn loaded(&self) -> String {
        self.event("a load", |e| match e {
            ViewEvent::Loaded(url) => Some(url.clone()),
            _ => None,
        })
    }

    /// What a script says, over the protocol an agent uses.
    fn ask(&self, script: &str) -> Value {
        let answer: Rc<RefCell<Option<Result<Value, String>>>> = Rc::default();
        let slot = answer.clone();
        self.view.cdp_send(
            "Runtime.evaluate",
            json!({"expression": script, "returnByValue": true, "awaitPromise": true}),
            None,
            Box::new(move |a| *slot.borrow_mut() = Some(a)),
        );
        let answer = self.until(script, |_| answer.borrow_mut().take());
        // A page that is just being replaced gives none.
        answer.map_or(Value::Null, |a| a["result"]["value"].clone())
    }

    fn becomes(&self, script: &str, wanted: Value) {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let now = self.ask(script);
            if now == wanted {
                return;
            }
            assert!(Instant::now() < end, "{script}: {now}, not {wanted}");
            self.rest(Duration::from_millis(40));
        }
    }

    fn show(&self, width: f32, height: f32, scale: f32) {
        self.view.set_bounds(
            Bounds {
                x: 100.0,
                y: 50.0,
                width,
                height,
            },
            scale,
        );
        self.view.set_visible(true);
    }

    /// A whole Chrome rounds its window up, by less than a point at each edge.
    fn sized(&self, width: u32, height: u32) -> Picture {
        self.until(&format!("a {width}x{height} picture"), |b| {
            let picture = locked(&b.picture);
            picture
                .as_ref()
                .filter(|(w, h, _)| {
                    (width..=width + 2).contains(w) && (height..=height + 2).contains(h)
                })
                .cloned()
        })
    }

    fn press(&self, x: f32, y: f32, button: Button) {
        for down in [true, false] {
            self.view.input(Input::Button {
                x,
                y,
                button,
                down,
                clicks: 1,
                mods: Mods::default(),
            });
        }
    }

    fn key(&self, key: &str, code: &str, mods: Mods) {
        for down in [true, false] {
            self.view.input(Input::Key(KeyStroke {
                key: key.into(),
                code: code.into(),
                mods,
                down,
                repeat: false,
            }));
        }
    }

    /// The middle of an element, in window points.
    fn middle(&self, selector: &str) -> (f32, f32) {
        let at = self.ask(&format!(
            "(() => {{ const r = document.querySelector('{selector}').getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]; }})()"
        ));
        let n = |i: usize| at[i].as_f64().expect("a number") as f32;
        (n(0), n(1))
    }

    fn click(&self, selector: &str) {
        let (x, y) = self.middle(selector);
        self.press(x, y, Button::Left);
    }

    fn asks<T>(&self, what: &str, mut pick: impl FnMut(&PageAsks) -> Option<T>) -> T {
        self.event(what, |e| match e {
            ViewEvent::Painted(asks) => pick(asks),
            _ => None,
        })
    }
}

const CTRL: Mods = Mods {
    alt: false,
    ctrl: true,
    meta: false,
    shift: false,
};

#[test]
fn a_page_loads_and_the_toolbar_hears_of_it() {
    let (port, _) = serve(&[
        (
            "/",
            "<title>One</title><link rel=icon href=/i.png><a id=a href=/two>two</a> <a id=w target=_blank href=/other>new</a>",
        ),
        ("/two", "<title>Two</title>two"),
    ]);
    let url = |path: &str| format!("http://127.0.0.1:{port}{path}");
    let Some(b) = bench(at(url("/"))) else {
        return;
    };
    b.event("a start", |e| {
        (*e == ViewEvent::Navigating(url("/"))).then_some(())
    });
    let seen: Vec<ViewEvent> = b.until("title, icon and end", |b| {
        let seen = b.events.borrow();
        (seen.contains(&ViewEvent::Title("One".into()))
            && seen.contains(&ViewEvent::Favicon(url("/i.png")))
            && seen.contains(&ViewEvent::Loaded(url("/"))))
        .then(|| seen.clone())
    });
    assert!(!seen.iter().any(|e| matches!(e, ViewEvent::Failed { .. })));
    assert_eq!(
        (b.view.can_go_back(), b.view.can_go_forward()),
        (false, false)
    );
    b.events.borrow_mut().clear();

    b.show(400.0, 300.0, 1.0);
    b.click("#a");
    assert_eq!(b.loaded(), url("/two"));
    assert_eq!(
        (b.view.can_go_back(), b.view.can_go_forward()),
        (true, false)
    );
    b.view.go_back();
    assert_eq!(b.loaded(), url("/"));
    assert_eq!(
        (b.view.can_go_back(), b.view.can_go_forward()),
        (false, true)
    );
    b.ask("history.pushState(0, '', '/pushed')");
    b.event("a new address", |e| {
        (*e == ViewEvent::UrlChanged).then_some(())
    });
    assert_eq!(b.view.url(), Some(url("/pushed")));
    b.click("#w");
    let asked = b.event("a new window", |e| match e {
        ViewEvent::NewWindow(url) => Some(url.clone()),
        _ => None,
    });
    assert_eq!(asked, url("/other"));
}

#[test]
fn a_page_that_cannot_be_reached_says_why() {
    // A port that was free a moment ago.
    let gone = TcpListener::bind("127.0.0.1:0")
        .expect("a port")
        .local_addr()
        .expect("address");
    let (port, _) = serve(&[("/", "<a id=a>x</a>")]);
    let Some(b) = bench(at(format!("http://{gone}/x"))) else {
        return;
    };
    let failed = |b: &Bench| {
        b.event("a failure", |e| match e {
            ViewEvent::Failed { url, description } => Some((url.clone(), description.clone())),
            _ => None,
        })
    };
    let refused = (
        format!("http://{gone}/x"),
        "ERR_CONNECTION_REFUSED".to_owned(),
    );
    assert_eq!(failed(&b), refused);
    b.view.load_url(&format!("http://127.0.0.1:{port}/"));
    b.until("the page", |b| {
        b.events
            .borrow()
            .iter()
            .any(|e| matches!(e, ViewEvent::Loaded(url) if url.contains(&port.to_string())))
            .then_some(())
    });
    b.events.borrow_mut().clear();
    // The page's own navigation, which nobody asked the browser for.
    b.ask(&format!("location.href = 'http://{gone}/x'; 0"));
    assert_eq!(failed(&b), refused);
}

#[test]
fn pictures_are_as_sharp_as_the_display_and_a_still_page_sends_none() {
    let (port, _) = serve(&[(
        "/",
        "<body style='margin:0;background:#00f'><input id=i style='position:absolute;top:100px'><div style='width:50%;height:3px;background:red'>",
    )]);
    let Some(b) = bench(at(format!("http://127.0.0.1:{port}/"))) else {
        return;
    };
    b.loaded();
    for (scale, w, h) in [
        (1.0, 401, 300),
        (1.25, 502, 375),
        (1.5, 602, 450),
        (2.0, 802, 600),
    ] {
        b.show(401.0, 300.0, scale);
        b.sized(w, h);
        assert_eq!(
            b.ask("devicePixelRatio").as_f64(),
            Some(scale.into()),
            "at {scale}"
        );
        // The window is whole device pixels; what is over is cut off when it is drawn.
        let wide = b.ask("innerWidth").as_u64().expect("a width");
        assert!((401..=402).contains(&wide), "{wide} at {scale}");
        let high = b.ask("innerHeight").as_u64().expect("a height");
        assert!((300..=302).contains(&high), "{high} at {scale}");
        // Painted to its last corner, once the page has laid itself out for the new size.
        b.until("the corner's blue", |b| {
            let picture = locked(&b.picture);
            let (across, _, rgba) = picture.as_ref()?;
            let last = (((h - 1) * across + w - 1) * 4) as usize;
            (rgba.get(last..last + 4)? == [0, 0, 255, 255]).then_some(())
        });
    }
    b.view.set_zoom(2.0);
    b.becomes("[innerWidth, devicePixelRatio]", json!([201, 4]));
    b.view.set_zoom(1.0);
    b.view.set_device(Some((800, 600, 0.5)));
    b.becomes("[innerWidth, devicePixelRatio]", json!([800, 1]));
    b.view.set_device(None);
    b.becomes("[innerWidth, devicePixelRatio]", json!([401, 2]));

    b.rest(Duration::from_millis(800));
    let before = *locked(&b.pictures);
    b.rest(Duration::from_secs(2));
    assert_eq!(*locked(&b.pictures), before, "a still page");
    b.view.set_visible(false);
    b.becomes("document.visibilityState", json!("hidden"));
    b.ask("document.body.style.background = 'lime'; 0");
    b.rest(Duration::from_millis(500));
    assert_eq!(*locked(&b.pictures), before, "a hidden page");
    b.view.set_visible(true);
    b.until("the new color", |b| {
        locked(&b.picture)
            .as_ref()
            .is_some_and(|(_, _, p)| p[p.len() - 4..] == [0, 255, 0, 255])
            .then_some(())
    });
}

#[test]
fn a_page_nobody_watches_can_be_photographed() {
    let (port, _) = serve(&[("/", "<h1>hi</h1>")]);
    let Some(bench) = bench(at(format!("http://127.0.0.1:{port}/"))) else {
        return;
    };
    bench.loaded();
    let photograph = |view: &dyn View, what: &str| {
        let taken: Rc<std::cell::RefCell<Option<bool>>> = Rc::default();
        let kept = taken.clone();
        view.cdp_send(
            "Page.captureScreenshot",
            json!({"format": "png"}),
            None,
            Box::new(move |answer| {
                let png = answer.is_ok_and(|a| a["data"].as_str().is_some_and(|d| d.len() > 100));
                *kept.borrow_mut() = Some(png);
            }),
        );
        assert!(bench.until(what, |_| *taken.borrow()));
    };
    for (visible, what) in [(true, "a picture"), (false, "one of a hidden page")] {
        bench.view.set_visible(visible);
        photograph(bench.view.as_ref(), what);
        photograph(bench.view.as_ref(), what);
    }
    let url = format!("http://127.0.0.1:{port}/");
    let never_shown = bench.factory.create(at(url), Rc::new(|_| {}));
    let never_shown = never_shown.expect("a view");
    let point = Bounds {
        width: 1.0,
        height: 1.0,
        ..Bounds::default()
    };
    never_shown.set_bounds(point, 1.0);
    never_shown.set_visible(true);
    never_shown.cdp_send(
        "Emulation.setDeviceMetricsOverride",
        json!({"width": 688, "height": 800, "deviceScaleFactor": 1, "mobile": false}),
        None,
        Box::new(|_| {}),
    );
    bench.rest(Duration::from_millis(700));
    photograph(never_shown.as_ref(), "one of a page that is never shown");
}

#[test]
fn a_person_types_clicks_scrolls_copies_and_pastes() {
    let (port, _) = serve(&[(
        "/",
        "<style>body{margin:0;height:4000px}#l{cursor:pointer}</style><input id=i><button id=b onclick='n=(window.n||0)+1'>b</button><select id=s><option>a<option>b<option>c</select><span id=l>link</span><div id=d draggable=true>drag</div><div id=t>to</div><script>t.ondragover=e=>e.preventDefault();t.ondrop=e=>{window.got=e.dataTransfer.getData('text/plain')};d.ondragstart=e=>e.dataTransfer.setData('text/plain','it')</script>",
    )]);
    let Some(b) = bench(at(format!("http://127.0.0.1:{port}/"))) else {
        return;
    };
    b.loaded();
    b.show(600.0, 400.0, 1.0);
    b.sized(600, 400);
    b.view.input(Input::Focus(true));
    b.click("#b");
    b.becomes("window.n", json!(1));
    b.click("#i");
    b.key("a", "KeyA", Mods::default());
    b.view.input(Input::Compose {
        text: "にほ".into(),
        cursor: None,
    });
    b.becomes("i.value", json!("aにほ"));
    b.view.input(Input::Text("日本".into()));
    b.becomes("i.value", json!("a日本"));

    b.key("a", "KeyA", CTRL);
    b.key("c", "KeyC", CTRL);
    let copied = b.asks("the copy", |a| match a {
        PageAsks::Copied(text) => Some(text.clone()),
        _ => None,
    });
    assert_eq!(copied, "a日本");
    b.key("End", "End", Mods::default());
    b.view.input(Input::Paste("-x".into()));
    // Typed right after it, so it comes after it.
    b.key("!", "Digit1", Mods::default());
    b.becomes("i.value", json!("a日本-x!"));
    // A page does not read what was pasted elsewhere.
    b.becomes(
        "navigator.clipboard.readText().then(() => 'read', () => 'refused')",
        json!("refused"),
    );

    b.click("#s");
    b.key("ArrowDown", "ArrowDown", Mods::default());
    b.key("Enter", "Enter", Mods::default());
    b.becomes("s.value", json!("b"));

    let (x, y) = b.middle("#l");
    b.view.input(Input::Move {
        x,
        y,
        mods: Mods::default(),
    });
    b.asks("a hand", |a| {
        (*a == PageAsks::Cursor("pointer".into())).then_some(())
    });

    let (from, to) = (b.middle("#d"), b.middle("#t"));
    let button = |(x, y): (f32, f32), down| {
        b.view.input(Input::Button {
            x,
            y,
            button: Button::Left,
            down,
            clicks: 1,
            mods: Mods::default(),
        });
    };
    button((10.0, from.1), true);
    for i in 1..=10 {
        b.view.input(Input::Move {
            x: 10.0 + i as f32 * 3.0,
            y: from.1 + (to.1 - from.1) * i as f32 / 10.0,
            mods: Mods::default(),
        });
        b.rest(Duration::from_millis(60));
    }
    button((40.0, to.1), false);
    b.becomes("window.got", json!("it"));

    for _ in 0..5 {
        b.view.input(Input::Wheel {
            x: 300.0,
            y: 200.0,
            dx: 0.0,
            dy: -60.0,
            mods: Mods::default(),
        });
    }
    b.becomes("scrollY", json!(300));
}

#[test]
fn a_page_asks_ochre_for_what_a_window_would_do() {
    let (port, _) = serve(&[(
        "/",
        "<a id=a href=/x>a link</a><input type=file multiple id=f><button id=b onclick=\"window.r=prompt('Name?','me')\">b</button><p>One one <b>ONE</b></p>",
    )]);
    let Some(b) = bench(at(format!("http://127.0.0.1:{port}/"))) else {
        return;
    };
    b.loaded();
    b.show(600.0, 400.0, 1.0);
    b.sized(600, 400);
    let (x, y) = b.middle("#a");
    b.press(x, y, Button::Right);
    let target = b.asks("the menu", |a| match a {
        PageAsks::Menu(target) => Some(target.clone()),
        _ => None,
    });
    assert_eq!(target.link, Some(format!("http://127.0.0.1:{port}/x")));
    assert!(!target.editable);

    b.click("#b");
    let dialog = b.asks("the dialog", |a| match a {
        PageAsks::Dialog(Some(dialog)) => Some(dialog.clone()),
        _ => None,
    });
    assert_eq!(
        (
            dialog.kind.as_str(),
            dialog.message.as_str(),
            dialog.text.as_str()
        ),
        ("prompt", "Name?", "me")
    );
    b.view.answer_dialog(true, "you");
    b.asks("its end", |a| (*a == PageAsks::Dialog(None)).then_some(()));
    b.becomes("window.r", json!("you"));

    b.click("#f");
    let multiple = b.asks("the files", |a| match a {
        PageAsks::Files { multiple } => Some(*multiple),
        _ => None,
    });
    assert!(multiple);
    let file = b.dir.path().join("a file.txt");
    std::fs::write(&file, "x").expect("write");
    b.view.choose_files(vec![file]);
    b.becomes("f.files.length && f.files[0].name", json!("a file.txt"));

    let found = |b: &Bench| {
        b.event("a find", |e| match e {
            ViewEvent::FindResult { active, matches } => Some((*active, *matches)),
            _ => None,
        })
    };
    b.view.find("one", true, true);
    assert_eq!(found(&b), (1, 3));
    b.view.find("one", true, false);
    assert_eq!(found(&b), (2, 3));
    b.view.find("nowhere", true, true);
    assert_eq!(found(&b), (0, 0));

    b.view.set_color_scheme("dark");
    b.becomes(
        "matchMedia('(prefers-color-scheme: dark)').matches",
        json!(true),
    );
    b.ask("window.v = new Audio(); v.play().catch(() => 0); 0");
    b.view.set_muted(true);
    b.ask("v.play().catch(() => 0); 0");
    b.becomes("v.muted", json!(true));
    b.view.set_muted(false);
    b.becomes("v.muted", json!(false));
    b.becomes("navigator.userAgent.includes('Headless')", json!(false));
}

#[test]
fn a_sign_in_waits_for_an_answer_and_a_file_is_saved() {
    let (port, _) = serve(&[("/secret", "inside"), ("/f.bin", "the file"), ("/", "x")]);
    let url = |path: &str| format!("http://127.0.0.1:{port}{path}");
    let Some(b) = bench(at(url("/secret"))) else {
        return;
    };
    let (id, origin, realm) = b.event("a sign-in", |e| match e {
        ViewEvent::AuthRequired { id, origin, realm } => Some((*id, origin.clone(), realm.clone())),
        _ => None,
    });
    assert_eq!((origin, realm.as_str()), (url(""), "Staging area"));
    b.view.answer_auth(id, Some(("u".into(), "p".into())));
    assert_eq!(b.loaded(), url("/secret"));
    b.becomes("document.body.innerText", json!("inside"));

    std::fs::create_dir_all(b.dir.path().join("saved")).expect("dir");
    std::fs::write(b.dir.path().join("saved/f.bin"), "mine").expect("write");
    b.view.load_url(&url("/f.bin"));
    let saved_to = b.event("a download", |e| match e {
        ViewEvent::Download { saved_to, .. } => Some(PathBuf::from(saved_to)),
        _ => None,
    });
    assert_eq!(saved_to, b.dir.path().join("saved/f (1).bin"));
    b.until("the file", |_| {
        std::fs::read_to_string(&saved_to)
            .ok()
            .filter(|t| t == "the file")
    });
    b.rest(Duration::from_millis(300));
    assert!(
        !b.events
            .borrow()
            .iter()
            .any(|e| matches!(e, ViewEvent::Loaded(_)))
    );
}

/// A sandboxed page, the names the proxy was asked for, and a server that must stay unasked.
fn sandboxed(page: &str) -> Option<(Bench, Asked, u16, Asked)> {
    let (served, _) = serve(&[
        ("/", page),
        (
            "/inner",
            "<script>window.ipc && ipc.postMessage('from a frame')</script>",
        ),
    ]);
    let (forbidden, touched) = serve(&[("/", "private")]);
    let (proxy_port, names) = proxy(served);
    let b = bench(ViewSpec {
        sandbox: Some(Sandbox {
            proxy_port,
            origin: "http://page.test".into(),
        }),
        ..at("http://page.test/".into())
    })?;
    b.loaded();
    Some((b, names, forbidden, touched))
}

#[test]
fn a_sandboxed_page_can_speak_and_its_frames_cannot() {
    let Some((b, ..)) = sandboxed(
        "<iframe src=/inner></iframe><script>onload = () => setTimeout(() => ipc.postMessage('hello'), 300)</script>",
    ) else {
        return;
    };
    let said = b.event("a word", |e| match e {
        ViewEvent::Page(text) => Some(text.clone()),
        _ => None,
    });
    assert_eq!(said, "hello");
    b.rest(Duration::from_millis(300));
    assert!(
        !b.events
            .borrow()
            .iter()
            .any(|e| matches!(e, ViewEvent::Page(_)))
    );
    // What our own script says stays between it and Ochre.
    assert_eq!(
        b.ask("[typeof __ochrePost, typeof __ochreFind, Object.isFrozen(ipc)]"),
        json!(["undefined", "undefined", true])
    );
}

#[test]
fn a_sandboxed_page_stays_at_its_own_address() {
    let Some((b, _, forbidden, touched)) = sandboxed("<title>mine</title>here") else {
        return;
    };
    let places = [
        format!("http://127.0.0.1:{forbidden}/"),
        format!("http://localhost:{forbidden}/"),
        "http://page.test.evil.test/".to_owned(),
        "https://page.test/".to_owned(),
        "file:///etc/passwd".to_owned(),
        "chrome://version".to_owned(),
        "data:text/html,x".to_owned(),
    ];
    for place in &places {
        b.ask(&format!("location.href = {}; 0", json!(place)));
        b.rest(Duration::from_millis(250));
        assert_eq!(
            b.ask("location.origin + document.title"),
            "http://page.testmine",
            "{place}"
        );
    }
    b.ask(&format!(
        "document.body.insertAdjacentHTML('beforeend', '<form id=f method=post action=http://127.0.0.1:{forbidden}/></form>'); f.submit(); 0"
    ));
    b.rest(Duration::from_millis(250));
    assert_eq!(b.ask("document.title"), "mine");
    // A `blob:` of its own origin asks no one first; it is taken away again.
    b.ask("location.href = URL.createObjectURL(new Blob(['<title>b</title>'], {type: 'text/html'})); 0");
    b.becomes("location.href", json!("about:blank"));
    b.view.load_url("http://127.0.0.1/");
    b.rest(Duration::from_millis(250));
    assert_eq!(b.view.url().as_deref(), Some("about:blank"));
    assert_eq!(*locked(&touched), Vec::<String>::new());
    assert!(!b.events.borrow().iter().any(|e| matches!(
        e,
        ViewEvent::Navigating(url) if !url.starts_with("http://page.test/") && url != "about:blank"
    )));
}

#[test]
fn a_sandboxed_page_has_only_the_proxy_as_its_network() {
    let Some((b, names, forbidden, touched)) = sandboxed("here") else {
        return;
    };
    let refused = |script: String| {
        assert_eq!(b.ask(&script), "refused", "{script}");
    };
    for host in ["127.0.0.1", "localhost", "[::1]"] {
        refused(format!(
            "fetch('http://{host}:{forbidden}/', {{mode: 'no-cors'}}).then(() => 'read', () => 'refused')"
        ));
    }
    refused(format!(
        "new Promise(r => {{ const s = new WebSocket('ws://127.0.0.1:{forbidden}/'); s.onopen = () => r('open'); s.onerror = () => r('refused'); }})"
    ));
    refused(format!(
        "new Promise(r => {{ const i = new Image(); i.onload = () => r('read'); i.onerror = () => r('refused'); i.src = 'http://127.0.0.1:{forbidden}/'; }})"
    ));
    assert_eq!(*locked(&touched), Vec::<String>::new());
    // They were asked of the proxy, which is what refused them.
    assert!(locked(&names).contains(&format!("127.0.0.1:{forbidden}")));
    // No address of this machine is offered to a peer.
    let offered = b.ask(
        "new Promise(r => { const c = new RTCPeerConnection({iceServers: [{urls: 'stun:127.0.0.1:9'}]}); const all = []; c.createDataChannel('x'); c.onicecandidate = e => e.candidate ? all.push(e.candidate.candidate) : r(all.filter(x => /udp/i.test(x)).length); c.createOffer().then(o => c.setLocalDescription(o)); setTimeout(() => r(all.filter(x => /udp/i.test(x)).length), 3000); })",
    );
    assert_eq!(offered, 0);
}

#[test]
fn a_sandboxed_page_opens_saves_and_asks_nothing() {
    let Some((b, ..)) = sandboxed("<title>mine</title>here") else {
        return;
    };
    assert_eq!(b.ask("window.open('http://page.test/') === null"), true);
    b.ask("(() => { const a = document.createElement('a'); a.href = URL.createObjectURL(new Blob(['x'])); a.download = 'x.txt'; a.click(); })()");
    assert_eq!(b.ask("confirm('sure?')"), false);
    b.rest(Duration::from_millis(500));
    let saved = b.dir.path().join("saved");
    assert!(!saved.exists() || std::fs::read_dir(saved).expect("dir").next().is_none());
    assert!(!b.events.borrow().iter().any(|e| matches!(
        e,
        ViewEvent::Download { .. } | ViewEvent::Painted(PageAsks::Dialog(_))
    )));
}

#[test]
fn a_private_page_keeps_its_cookies_to_itself_and_one_browser_runs_them_all() {
    let (port, _) = serve(&[("/", "x")]);
    let url = format!("http://127.0.0.1:{port}/");
    let Some(mut b) = bench(at(url.clone())) else {
        return;
    };
    b.loaded();
    b.ask("document.cookie = 'a=1'; 0");
    let cookie = |b: &Bench| b.ask("document.cookie");
    let another = |b: &mut Bench, incognito: bool| {
        let events = b.events.clone();
        let spec = ViewSpec {
            zoom: 1.0,
            incognito,
            ..at(url.clone())
        };
        let view = b
            .factory
            .create(spec, Rc::new(move |event| events.borrow_mut().push(event)))
            .expect("a view");
        // The first page stays open: a session cookie ends with the last window.
        std::mem::replace(&mut b.view, view)
    };
    let _first = another(&mut b, true);
    b.loaded();
    assert_eq!(cookie(&b), "");
    another(&mut b, false);
    b.loaded();
    assert_eq!(cookie(&b), "a=1");
    assert_eq!(b.factory.0.browsers.borrow().len(), 1);
}

#[test]
fn a_browser_that_died_is_started_again_by_the_next_load() {
    let (port, _) = serve(&[("/", "<title>x</title>")]);
    let url = format!("http://127.0.0.1:{port}/");
    let Some(b) = bench(at(url.clone())) else {
        return;
    };
    b.loaded();
    let pid = |b: &Bench| {
        let browsers = b.factory.0.browsers.borrow();
        browsers
            .values()
            .filter_map(Weak::upgrade)
            .find_map(|b| b.pid())
    };
    let first = pid(&b).expect("a process");
    // SAFETY: the process group is the browser this test started.
    unsafe { libc::killpg(first, libc::SIGKILL) };
    b.event("its end", |e| {
        matches!(e, ViewEvent::Failed { .. }).then_some(())
    });
    assert_eq!(b.factory.problem(), None);
    b.view.reload();
    assert_eq!(b.loaded(), url);
    assert_ne!(pid(&b), Some(first));
}
