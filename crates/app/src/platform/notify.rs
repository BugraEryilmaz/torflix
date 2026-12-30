//! OS notifications: a toast on Windows, the notification center on macOS.
//! Background work posts them through [`Notifier`], so tests record them
//! instead of showing anything over the owner's screen.

/// Shows one notification. Failures are logged, never raised: a missing
/// notification service must not stop background work.
pub trait Notifier: Send + Sync {
    fn show(&self, title: &str, body: &str);
}

/// The operating system's notifications.
#[cfg(any(windows, target_os = "macos"))]
pub struct Os;

#[cfg(any(windows, target_os = "macos"))]
impl Notifier for Os {
    fn show(&self, title: &str, body: &str) {
        let shown = notify_rust::Notification::new()
            .appname("Torflix")
            .summary(title)
            .body(body)
            .show();
        if let Err(e) = shown {
            log::warn!("Cannot show a notification: {e}");
        }
    }
}

/// Keeps what would have been shown. For tests.
#[cfg(any(test, feature = "testing"))]
#[derive(Default)]
pub struct Recorded(pub std::sync::Mutex<Vec<(String, String)>>);

#[cfg(any(test, feature = "testing"))]
impl Notifier for Recorded {
    fn show(&self, title: &str, body: &str) {
        self.0.lock().unwrap().push((title.into(), body.into()));
    }
}
