//! The keys that work from any app, on Windows only (`RegisterHotKey`):
//! [`Shortcut::Stop`] and [`Shortcut::Talk`]. Each is held only while it has
//! something to do. Windows' own shortcuts use neither (Task Manager is
//! Ctrl+Shift+Esc). macOS and Linux have no global key: the app's own
//! buttons and commands do the same there.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    /// Takes back every app the user let agents use, and cuts live Poly.
    Stop,
    /// Starts and cuts live Poly.
    Talk,
}

impl Shortcut {
    /// The key, as the app shows it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Stop => "Ctrl+Alt+Esc",
            Self::Talk => "Ctrl+Alt+P",
        }
    }
}

#[cfg(windows)]
pub use imp::Hotkey;

#[cfg(windows)]
mod imp {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_ESCAPE, VK_P,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, WM_HOTKEY, WM_QUIT,
    };

    use super::Shortcut;

    /// Each key has a thread of its own, so one id serves them all.
    const ID: i32 = 0x5C4E;

    /// The key, registered on a thread of its own that sends to `pressed`
    /// each time it's pressed; dropping it unregisters the key.
    pub struct Hotkey {
        thread: u32,
    }

    impl Hotkey {
        /// `None` when another program holds the key.
        pub fn start(key: Shortcut, pressed: async_channel::Sender<()>) -> Option<Hotkey> {
            let key = match key {
                Shortcut::Stop => VK_ESCAPE,
                Shortcut::Talk => VK_P,
            };
            let (started, thread) = std::sync::mpsc::channel();
            std::thread::Builder::new()
                .name("screen-hotkey".into())
                .spawn(move || {
                    let mut msg = MSG::default();
                    // The thread's message queue, for the quit message.
                    let _ = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE) };
                    let registered = unsafe {
                        RegisterHotKey(
                            None,
                            ID,
                            MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                            u32::from(key.0),
                        )
                    }
                    .is_ok();
                    let _ = started.send(registered.then(|| unsafe { GetCurrentThreadId() }));
                    if !registered {
                        return;
                    }
                    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
                        if msg.message == WM_HOTKEY && pressed.send_blocking(()).is_err() {
                            break;
                        }
                    }
                    let _ = unsafe { UnregisterHotKey(None, ID) };
                })
                .ok()?;
            thread.recv().ok().flatten().map(|thread| Hotkey { thread })
        }
    }

    impl Drop for Hotkey {
        fn drop(&mut self) {
            let _ = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
        }
    }
}

/// No global key here (never made): the Stop button does it.
#[cfg(not(windows))]
pub enum Hotkey {}

#[cfg(not(windows))]
impl Hotkey {
    pub fn start(_key: Shortcut, _pressed: async_channel::Sender<()>) -> Option<Hotkey> {
        None
    }
}
