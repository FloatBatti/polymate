//! The server's icon in Windows' notification area. The server outlives the
//! app's window, so the icon is the server's: it says what runs, opens
//! Polymate, and quits it all, the server with it. It runs on a thread of
//! its own, with a window nobody sees: the icon's clicks come to it.
//!
//! A second copy of the server, with its own state folder
//! (`POLYMATE_SERVER_DIR`: a test, an isolated app), shows none.
//! `POLYMATE_SERVER_TRAY` says otherwise either way: `1` or `0`.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use gentle_core::locale::{self, Catalog};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Globalization::GetUserDefaultLocaleName;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, GetSystemMetricsForDpi,
    SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

/// What the server runs, as the icon says it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Running {
    pub working: usize,
    pub waiting: usize,
    /// Clients here that aren't the app: another machine's over SSH, or an
    /// app from before this icon, which doesn't quit with the server. Paired
    /// devices and phones are `reachable`'s.
    pub others: usize,
    /// Other devices may reach it: a phone, paired ones, the tailnet's.
    pub reachable: bool,
    /// The interface language of the app that came last.
    pub language: Option<String>,
}

/// What the icon asks of the server.
pub trait Host: Send + 'static {
    fn running(&self) -> Running;
    /// Quit the app and stop the server.
    fn quit(&self);
}

/// How often what the icon says is brought up to date.
const REFRESH: u32 = 2000;

/// How long the icon has to go as the server stops.
const GONE: Duration = Duration::from_secs(1);

const ICON: &[u8] = include_bytes!("../../../packaging/icons/icon.ico");

/// The icon's clicks.
const CLICKED: u32 = WM_APP;
/// The server stops: the icon goes.
const LEAVE: u32 = WM_APP + 1;

const OPEN: usize = 1;
const QUIT: usize = 2;

/// Whether this server shows the icon.
pub fn wanted() -> bool {
    let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    shows(
        var("POLYMATE_SERVER_TRAY").and_then(|set| set.into_string().ok()),
        var("POLYMATE_SERVER_DIR").is_some(),
    )
}

fn shows(set: Option<String>, second_copy: bool) -> bool {
    match set.as_deref() {
        Some("0") => false,
        Some(_) => true,
        None => !second_copy,
    }
}

/// The icon while it shows; dropping it takes it away.
pub struct Tray {
    /// Its window, once made (`HWND` as a number: it is another thread's).
    window: mpsc::Receiver<isize>,
    gone: mpsc::Receiver<()>,
}

impl Tray {
    /// Show the icon, on its own thread. Without a desktop (a session over
    /// SSH) it just isn't seen.
    pub fn show(host: impl Host) -> Self {
        let (made, window) = mpsc::channel();
        let (ended, gone) = mpsc::channel::<()>();
        let spawned = std::thread::Builder::new()
            .name("tray".into())
            .spawn(move || {
                let _ended = ended;
                if let Err(error) = run(Box::new(host), &made) {
                    eprintln!("no icon in the notification area: {error}");
                }
            });
        if let Err(error) = spawned {
            eprintln!("no icon in the notification area: {error}");
        }
        Self { window, gone }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        if let Ok(window) = self.window.recv_timeout(GONE) {
            let window = HWND(window as *mut _);
            // SAFETY: a window that is gone makes it fail and nothing else.
            let _ = unsafe { PostMessageW(Some(window), LEAVE, WPARAM(0), LPARAM(0)) };
            // It ends, dropping the sender, once the icon is gone.
            let _ = self.gone.recv_timeout(GONE);
        }
    }
}

/// The icon's thread's own: what its window's messages act on.
struct Icon {
    host: Box<dyn Host>,
    texts: Catalog,
    system_language: String,
    picture: HICON,
    /// What the icon says now; `None` until it is in the taskbar.
    shown: RefCell<Option<String>>,
    /// The taskbar was made again: every icon must be added again.
    taskbar_created: u32,
    /// The question before quitting is up.
    asking: Cell<bool>,
}

thread_local! {
    static CURRENT: RefCell<Option<Rc<Icon>>> = const { RefCell::new(None) };
}

fn run(host: Box<dyn Host>, made: &mpsc::Sender<isize>) -> windows::core::Result<()> {
    // SAFETY: plain calls of this thread's window, whose class and procedure
    // live as long as the process.
    unsafe {
        // Its menu and icon at the screen's own scale, not stretched.
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            lpszClassName: w!("PolymateServerTray"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let icon = Rc::new(Icon {
            host,
            texts: Catalog::builtin(),
            system_language: system_language(),
            picture: picture()?,
            shown: RefCell::new(None),
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            asking: Cell::new(false),
        });
        CURRENT.set(Some(icon.clone()));
        // Never shown, but a top-level one: only those hear the taskbar was
        // made again.
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class.lpszClassName,
            w!("Polymate"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )?;
        let _ = made.send(window.0 as isize);
        icon.refresh(window);
        SetTimer(Some(window), 1, REFRESH, None);
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        CURRENT.set(None);
    }
    Ok(())
}

unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // A clone: the menu and the question take messages of their own here.
    let icon = CURRENT.with_borrow(|icon| icon.clone());
    if let Some(icon) = icon {
        match message {
            WM_TIMER => icon.refresh(window),
            CLICKED if lparam.0 as u32 == WM_LBUTTONUP => open(),
            CLICKED if lparam.0 as u32 == WM_RBUTTONUP => icon.menu(window),
            // Closed from outside (`taskkill`): all of it, never the icon
            // alone, which would leave a server nobody sees.
            WM_CLOSE => icon.host.quit(),
            LEAVE => {
                // SAFETY: this thread's own window.
                let _ = unsafe { DestroyWindow(window) };
            }
            WM_DESTROY => {
                icon.remove(window);
                // SAFETY: ends this thread's message loop.
                unsafe { PostQuitMessage(0) };
            }
            _ if message == icon.taskbar_created => {
                icon.shown.replace(None);
                icon.refresh(window);
            }
            // SAFETY: what Windows handed this window, passed on.
            _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
        }
        return LRESULT(0);
    }
    // SAFETY: as above.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

impl Icon {
    fn texts(&self, running: &Running) -> Texts<'_> {
        let language = running.language.as_ref().unwrap_or(&self.system_language);
        Texts {
            catalog: &self.texts,
            language: language.clone(),
        }
    }

    /// Bring what the icon says up to date, adding it when it isn't there.
    fn refresh(&self, window: HWND) {
        let running = self.host.running();
        let says = format!("Polymate: {}", self.texts(&running).state(&running));
        let adds = match self.shown.borrow().as_ref() {
            Some(shown) if *shown == says => return,
            shown => shown.is_none(),
        };
        let mut data = self.data(window);
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        data.uCallbackMessage = CLICKED;
        data.hIcon = self.picture;
        let room = data.szTip.len() - 1;
        for (at, unit) in data.szTip[..room].iter_mut().zip(says.encode_utf16()) {
            *at = unit;
        }
        // SAFETY: `data` is whole, and its size says which version it is.
        let done = unsafe { Shell_NotifyIconW(if adds { NIM_ADD } else { NIM_MODIFY }, &data) };
        // Refused while there is no taskbar yet: tried again next time.
        if done.as_bool() {
            self.shown.replace(Some(says));
        }
    }

    fn remove(&self, window: HWND) {
        // SAFETY: as in `refresh`.
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &self.data(window)) };
    }

    fn data(&self, window: HWND) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: window,
            uID: 1,
            ..Default::default()
        }
    }

    fn menu(&self, window: HWND) {
        if self.asking.get() {
            return;
        }
        let running = self.host.running();
        let texts = self.texts(&running);
        // SAFETY: the menu is this call's own, and its texts outlive each
        // `AppendMenuW`, which copies them.
        let chosen = unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let state = HSTRING::from(texts.state(&running));
            let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, &state);
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            if app().is_some() {
                let open = HSTRING::from(texts.text("tray.open"));
                let _ = AppendMenuW(menu, MF_STRING, OPEN, &open);
                let _ = SetMenuDefaultItem(menu, OPEN as u32, 0);
            }
            let quit = HSTRING::from(texts.text("tray.quit"));
            let _ = AppendMenuW(menu, MF_STRING, QUIT, &quit);
            let mut at = POINT::default();
            let _ = GetCursorPos(&mut at);
            // In front, or the menu stays up when the person clicks away.
            let _ = SetForegroundWindow(window);
            let chosen = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                at.x,
                at.y,
                None,
                window,
                None,
            );
            let _ = DestroyMenu(menu);
            chosen.0 as usize
        };
        match chosen {
            OPEN => open(),
            QUIT => self.quit(),
            _ => {}
        }
    }

    /// Quit, asking first when that stops or cuts off something.
    fn quit(&self) {
        let running = self.host.running();
        let texts = self.texts(&running);
        if let Some(question) = texts.question(&running) {
            self.asking.set(true);
            // SAFETY: both texts outlive the box.
            let answer = unsafe {
                MessageBoxW(
                    None,
                    &HSTRING::from(question),
                    &HSTRING::from(texts.text("workspace.quit.title")),
                    MB_OKCANCEL | MB_ICONWARNING | MB_DEFBUTTON2 | MB_SETFOREGROUND | MB_TOPMOST,
                )
            };
            self.asking.set(false);
            if answer != IDOK {
                return;
            }
        }
        self.host.quit();
    }
}

struct Texts<'a> {
    catalog: &'a Catalog,
    language: String,
}

impl Texts<'_> {
    fn text<'a>(&'a self, key: &'a str) -> &'a str {
        self.catalog.text(&self.language, key)
    }

    /// The agents at work and waiting; nothing when there are none.
    fn agents(&self, running: &Running) -> Vec<String> {
        [
            (running.working, "tray.working.one", "tray.working.other"),
            (running.waiting, "tray.waiting.one", "tray.waiting.other"),
        ]
        .into_iter()
        .filter(|(count, ..)| *count > 0)
        .map(|(count, one, other)| {
            self.text(if count == 1 { one } else { other })
                .replacen("{}", &count.to_string(), 1)
        })
        .collect()
    }

    /// One line on what runs.
    fn state(&self, running: &Running) -> String {
        let agents = self.agents(running);
        if agents.is_empty() {
            self.text("tray.idle").to_string()
        } else {
            agents.join(", ")
        }
    }

    /// The question before quitting; `None` when it stops nothing and cuts
    /// nobody off.
    fn question(&self, running: &Running) -> Option<String> {
        let agents = self.agents(running);
        let mut says = Vec::new();
        if !agents.is_empty() {
            says.push(
                self.text("tray.quit.agents")
                    .replacen("{}", &agents.join(", "), 1),
            );
        }
        if running.reachable {
            says.push(self.text("tray.quit.reachable").to_string());
        }
        if running.others > 0 {
            says.push(self.text("tray.quit.others").to_string());
        }
        (!says.is_empty()).then(|| says.join("\n\n"))
    }
}

/// The system's language, until an app says its own.
fn system_language() -> String {
    let mut name = [0u16; 85];
    // SAFETY: it writes at most the buffer it is given.
    let length = unsafe { GetUserDefaultLocaleName(&mut name) };
    let name = &name[..usize::try_from(length - 1).unwrap_or(0)];
    locale::normalize(&String::from_utf16_lossy(name))
}

/// The app beside this program, when there is one.
fn app() -> Option<PathBuf> {
    let app = std::env::current_exe().ok()?.with_file_name("polymate.exe");
    app.is_file().then_some(app)
}

/// Open the app; one that runs already comes forward.
fn open() {
    let Some(app) = app() else {
        return;
    };
    // The click made this process the one that may take the front: passed on.
    // SAFETY: a plain call.
    let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    if let Err(error) = crate::service::open_app(&app) {
        eprintln!("could not open {}: {error}", app.display());
    }
}

/// The icon's picture at the size the taskbar draws.
fn picture() -> windows::core::Result<HICON> {
    // SAFETY: plain calls; the picture is a whole one of the file's.
    unsafe {
        let size = GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem());
        let image = image(ICON, size.unsigned_abs()).unwrap_or_default();
        CreateIconFromResourceEx(image, true, 0x0003_0000, size, size, LR_DEFAULTCOLOR)
    }
}

/// The smallest picture in the `.ico` file `ico` at least `size` pixels
/// wide, else its largest.
fn image(ico: &[u8], size: u32) -> Option<&[u8]> {
    let number = |at: usize, bytes: usize| -> Option<usize> {
        let bytes = ico.get(at..at + bytes)?;
        Some(
            bytes
                .iter()
                .rev()
                .fold(0, |sum, byte| (sum << 8) | usize::from(*byte)),
        )
    };
    let mut images = Vec::new();
    for index in 0..number(4, 2)? {
        let entry = 6 + index * 16;
        // 0 stands for 256.
        let width = match number(entry, 1)? {
            0 => 256,
            width => width as u32,
        };
        let (length, at) = (number(entry + 8, 4)?, number(entry + 12, 4)?);
        images.push((width, ico.get(at..at + length)?));
    }
    images.sort_by_key(|(width, _)| *width);
    let fits = images.iter().find(|(width, _)| *width >= size);
    fits.or(images.last()).map(|(_, image)| *image)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running(working: usize, waiting: usize, reachable: bool) -> Running {
        Running {
            working,
            waiting,
            others: 0,
            reachable,
            language: None,
        }
    }

    #[test]
    fn it_says_what_runs_and_asks_only_when_quitting_stops_or_cuts_off_something() {
        let catalog = Catalog::builtin();
        let texts = |language: &str| Texts {
            catalog: &catalog,
            language: language.into(),
        };
        let en = texts("en");
        assert_eq!(en.state(&running(0, 0, true)), "No agent is working");
        assert_eq!(en.state(&running(1, 0, false)), "1 agent working");
        assert_eq!(
            en.state(&running(2, 1, false)),
            "2 agents working, 1 agent waiting for you"
        );
        assert_eq!(en.question(&running(0, 0, false)), None);
        let both = en.question(&running(2, 0, true)).unwrap();
        assert!(both.contains("2 agents working"), "{both}");
        assert!(both.contains("phone"), "{both}");
        let phone = en.question(&running(0, 0, true)).unwrap();
        assert!(!phone.contains("agent"), "{phone}");
        let others = Running {
            others: 1,
            ..Running::default()
        };
        assert!(en.question(&others).unwrap().contains("connected"));
        let all = Running {
            reachable: true,
            ..others
        };
        let all = en.question(&all).unwrap();
        assert!(
            all.contains("phone") && all.contains("older version"),
            "{all}"
        );

        let es = texts("es");
        assert_eq!(
            es.state(&running(1, 2, false)),
            "1 agente trabajando, 2 agentes esperándote"
        );
    }

    #[test]
    fn a_second_copy_shows_no_icon_unless_told_to() {
        assert!(shows(None, false));
        assert!(!shows(None, true));
        assert!(shows(Some("1".into()), true));
        assert!(!shows(Some("0".into()), false));
    }

    #[test]
    fn the_picture_is_the_smallest_one_that_fills_its_size() {
        let widths: Vec<usize> = [16, 17, 4000]
            .iter()
            .map(|size| image(ICON, *size).unwrap().len())
            .collect();
        assert!(widths[0] < widths[1] && widths[1] < widths[2], "{widths:?}");
        assert!(image(&[], 16).is_none());
        assert!(image(&ICON[..40], 16).is_none(), "a cut file");
    }
}
