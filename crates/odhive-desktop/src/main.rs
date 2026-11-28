//! OdHive desktop app: one window on the local OdHive service.
//!
//! The window shows the same pages as the browser tab, served by the
//! service on `http://localhost:<port>`; it is signed in with a one-time
//! code. The pages get no Tauri permissions (see `capabilities/`), and the
//! window never leaves the service's own pages.

#![forbid(unsafe_code)]

mod http;
mod private_dir;
mod service;

use anyhow::Context as _;
use odhive_core::config::AppPaths;
use tauri::{Manager as _, WebviewUrl, WebviewWindowBuilder};

fn main() -> anyhow::Result<()> {
    let paths = AppPaths::discover()?;
    let up = service::ensure(&paths)?;
    let port = up.state.port;
    let url: tauri::Url = up.login_url()?.parse().context("bad sign-in link")?;

    tauri::Builder::default()
        .setup(move |app| {
            // The web view keeps the session cookie (the API token) there.
            let data = app.path().app_local_data_dir()?;
            private_dir::ensure(&data)?;
            WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url))
                .data_directory(data)
                .title("OdHive")
                .inner_size(1280.0, 800.0)
                .min_inner_size(360.0, 480.0)
                .on_navigation(move |url| service::is_own_page(url, port))
                .build()?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .context("the OdHive window failed")
}
