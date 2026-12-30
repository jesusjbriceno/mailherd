//! MailHerd desktop app: tray icon, one window and a background worker.
//! It opens no ports, except a temporary one on 127.0.0.1 while the user
//! authorises an account in the browser.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use mailherd_engine::Engine;
use mailherd_service::{
    BrowserOpener, DisconnectResult, OverviewItem, Service, ServiceError, SystemBrowser,
};
use serde::Serialize;
use std::fs::File;
use std::io::Read;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, RunEvent, State, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_dialog::DialogExt;

/// Google's file is well under 1 KiB.
const MAX_CLIENT_FILE: u64 = 64 * 1024;

/// The only pages the window may open.
const PAGES: [(&str, &str); 3] = [
    (
        "project",
        "https://console.cloud.google.com/auth/overview/personal",
    ),
    (
        "api",
        "https://console.cloud.google.com/apis/library/gmail.googleapis.com",
    ),
    ("connections", "https://myaccount.google.com/connections"),
];

#[derive(Serialize)]
struct Overview {
    items: Vec<OverviewItem>,
    authorizing: bool,
}

#[tauri::command(async)]
fn overview(service: State<'_, Service>) -> Result<Overview, ServiceError> {
    Ok(Overview {
        items: service.overview()?,
        authorizing: service.authorizing(),
    })
}

#[tauri::command(async)]
fn setup_sample(service: State<'_, Service>) -> Result<(), ServiceError> {
    service.add_samples()
}

#[tauri::command(async)]
fn remove_samples(service: State<'_, Service>) -> Result<(), ServiceError> {
    service.remove_samples()
}

/// The file holds a secret, so it is chosen and read here, never in the window.
/// Returns false if the user closed the file dialog.
#[tauri::command(async)]
fn add_gmail(
    app: AppHandle,
    service: State<'_, Service>,
    account: Option<&str>,
) -> Result<bool, ServiceError> {
    let mut dialog = app
        .dialog()
        .file()
        .set_title("Elige el archivo descargado de Google")
        .add_filter("Archivo de Google (.json)", &["json"]);
    // Where the browser leaves it.
    if let Ok(downloads) = app.path().download_dir() {
        dialog = dialog.set_directory(downloads);
    }
    let picked = dialog.blocking_pick_file();
    let Some(picked) = picked else {
        return Ok(false);
    };
    let path = picked
        .into_path()
        .map_err(|_| ServiceError::InvalidClientFile)?;
    let mut file = Vec::new();
    File::open(path)
        .and_then(|source| source.take(MAX_CLIENT_FILE).read_to_end(&mut file))
        .map_err(|_| ServiceError::InvalidClientFile)?;
    let added = service.add_gmail(&file, account);
    // The browser is in front, or the window was closed meanwhile.
    show(&app);
    added.map(|_| true)
}

#[tauri::command(async)]
fn cancel_gmail(service: State<'_, Service>) -> Result<(), ServiceError> {
    service.cancel_authorization()
}

#[tauri::command(async)]
fn open_page(page: &str) -> Result<(), ServiceError> {
    let (_, url) = PAGES
        .iter()
        .find(|(name, _)| *name == page)
        .ok_or(ServiceError::Invalid)?;
    SystemBrowser.open(url)
}

#[tauri::command(async)]
fn start(service: State<'_, Service>, account: &str, request: &str) -> Result<(), ServiceError> {
    service.start(account, request)
}

#[tauri::command(async)]
fn pause(service: State<'_, Service>, account: &str) -> Result<(), ServiceError> {
    service.pause(account)
}

#[tauri::command(async)]
fn resume(service: State<'_, Service>, account: &str) -> Result<(), ServiceError> {
    service.resume(account)
}

#[tauri::command(async)]
fn disconnect(
    service: State<'_, Service>,
    account: &str,
) -> Result<DisconnectResult, ServiceError> {
    service.disconnect(account)
}

/// Whether Google revoked the access, or null if it cannot be known.
#[tauri::command(async)]
fn delete_data(service: State<'_, Service>, account: &str) -> Result<Option<bool>, ServiceError> {
    service.delete_local_data(account)
}

#[tauri::command]
fn quit(app: AppHandle) {
    app.exit(0);
}

/// Shows the window, creating it if needed. Closing it frees the web view.
/// Creating a web view inside an event handler can deadlock on Windows.
fn show(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
            return;
        }
        let _ = WebviewWindowBuilder::new(&app, "main", WebviewUrl::default())
            .title("MailHerd")
            .inner_size(1080.0, 760.0)
            .min_inner_size(420.0, 480.0)
            .on_navigation(|url| {
                url.scheme() == "tauri" || url.host_str() == Some("tauri.localhost")
            })
            .build();
    });
}

fn tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Abrir MailHerd", true, None::<&str>)?;
    let exit = MenuItem::with_id(app, "exit", "Salir por completo", true, None::<&str>)?;
    let mut tray = TrayIconBuilder::new()
        .tooltip("MailHerd")
        .menu(&Menu::with_items(app, &[&open, &exit])?)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show(app),
            "exit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

fn main() {
    tauri::Builder::default()
        // First, so that a second launch ends before touching the store.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| show(app)))
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            overview,
            setup_sample,
            remove_samples,
            add_gmail,
            cancel_gmail,
            open_page,
            start,
            pause,
            resume,
            disconnect,
            delete_data,
            quit
        ])
        .setup(|app| {
            let data = app.path().app_local_data_dir()?;
            let service = Service::production(
                Engine::open(data.join("mailherd.sqlite"))?,
                data.join("credentials"),
            );
            service.startup()?;
            app.manage(service);
            tray(app.handle())?;
            show(app.handle());
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("MailHerd could not start")
        .run(|_, event| {
            // Closing the window keeps the tray icon. Only an explicit exit has a code.
            if let RunEvent::ExitRequested {
                code: None, api, ..
            } = event
            {
                api.prevent_exit();
            }
        });
}
