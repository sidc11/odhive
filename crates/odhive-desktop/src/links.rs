//! Where a link the window is asked to show goes: the service's own pages
//! (and the app's starting page) stay in the window, outside links open in
//! the user's browser, anything else is dropped.

use std::process::{Command, Stdio};

use tauri::Url;

/// What to do with a link.
#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    /// Show it in the window.
    Window,
    /// Hand it to the browser.
    Browser,
    /// Drop it.
    Nowhere,
}

/// Decides where `url` goes. `port` is the service's port once it is known.
pub fn target(url: &Url, port: Option<u16>) -> Target {
    if !url.username().is_empty() || url.password().is_some() {
        return Target::Nowhere;
    }
    if is_starting_page(url) {
        return Target::Window;
    }
    let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    match url.scheme() {
        "http" if loopback && port.is_some() && url.port() == port => Target::Window,
        // A local Odoo, or the service in a browser tab.
        "http" if loopback && url.port().is_some() => Target::Browser,
        "https" if url.host_str().is_some_and(|h| !h.is_empty()) => Target::Browser,
        _ => Target::Nowhere,
    }
}

/// The link the About page follows to ask the app to check for updates. It
/// is never loaded: the window stops at it and runs the check.
pub const CHECK_FOR_UPDATES: &str = "/desktop/check-for-updates";

/// Whether `url` is the service's own [`CHECK_FOR_UPDATES`] link (exactly:
/// no user, query or fragment).
pub fn is_check_for_updates(url: &Url, port: Option<u16>) -> bool {
    let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    url.scheme() == "http"
        && loopback
        && port.is_some()
        && url.port() == port
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == CHECK_FOR_UPDATES
        && url.query().is_none()
        && url.fragment().is_none()
}

/// The page the window shows while the service starts, bundled with the app.
fn is_starting_page(url: &Url) -> bool {
    url.scheme() == "tauri" && url.host_str() == Some("localhost")
}

/// Opens `url` in the user's browser (`$BROWSER`, `open` or `xdg-open`,
/// with the link as its one argument, never a shell). Only links that
/// [`target`] sends to the browser are opened.
pub fn open_in_browser(url: &Url, port: Option<u16>) {
    if target(url, port) != Target::Browser {
        return;
    }
    let Some(opener) = odhive_core::browser::opener() else {
        eprintln!("odhive-desktop: no browser found to open {url}");
        return;
    };
    let spawned = Command::new(&opener)
        .arg(url.as_str())
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    match spawned {
        // Waited for so it leaves no zombie (xdg-open returns at once, a
        // browser named in `$BROWSER` may keep running).
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(e) => eprintln!("odhive-desktop: could not run {}: {e}", opener.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(url: &str, port: Option<u16>) -> Target {
        target(&Url::parse(url).unwrap(), port)
    }

    #[test]
    fn service_pages_and_the_starting_page_stay_in_the_window() {
        assert_eq!(at("http://localhost:7069/", Some(7069)), Target::Window);
        assert_eq!(
            at("http://127.0.0.1:7069/logs/a/b", Some(7069)),
            Target::Window
        );
        assert_eq!(at("http://[::1]:7069/help", Some(7069)), Target::Window);
        assert_eq!(at("tauri://localhost/", None), Target::Window);
        assert_eq!(
            at("tauri://localhost/index.html", Some(7069)),
            Target::Window
        );
    }

    #[test]
    fn outside_links_and_local_odoo_go_to_the_browser() {
        assert_eq!(
            at("https://github.com/sidc11/odhive", Some(7069)),
            Target::Browser
        );
        assert_eq!(at("http://127.0.0.1:8069/web", Some(7069)), Target::Browser);
        assert_eq!(at("http://localhost:8069/", Some(7069)), Target::Browser);
        // Before the port is known nothing local stays in the window.
        assert_eq!(at("http://localhost:7069/", None), Target::Browser);
    }

    #[test]
    fn only_the_services_own_check_link_asks_for_a_check() {
        let at = |url: &str, port| is_check_for_updates(&Url::parse(url).unwrap(), port);
        assert!(at(
            "http://localhost:7069/desktop/check-for-updates",
            Some(7069)
        ));
        assert!(at(
            "http://127.0.0.1:7069/desktop/check-for-updates",
            Some(7069)
        ));
        assert!(at(
            "http://[::1]:7069/desktop/check-for-updates",
            Some(7069)
        ));
        for url in [
            "http://localhost:8069/desktop/check-for-updates",
            "http://evil.example:7069/desktop/check-for-updates",
            "https://localhost:7069/desktop/check-for-updates",
            "http://user@localhost:7069/desktop/check-for-updates",
            "http://localhost:7069/desktop/check-for-updates?x=1",
            "http://localhost:7069/desktop/check-for-updates#x",
            "http://localhost:7069/desktop/check-for-updates/",
            "http://localhost:7069/desktop/",
            "tauri://localhost/desktop/check-for-updates",
        ] {
            assert!(!at(url, Some(7069)), "{url}");
        }
        // Before the service answers there is no About page to ask from.
        assert!(!at("http://localhost:7069/desktop/check-for-updates", None));
    }

    #[test]
    fn everything_else_goes_nowhere() {
        for url in [
            "http://localhost/",
            "http://evil.example:7069/",
            "http://evil.example/",
            "https://user@github.com/",
            "http://user:pw@localhost:7069/",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,<p>x",
            "mailto:a@b.example",
            "tauri://evil.example/",
            "ftp://example.com/",
        ] {
            assert_eq!(at(url, Some(7069)), Target::Nowhere, "{url}");
        }
    }
}
