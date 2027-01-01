//! MailHerd desktop app: tray icon, one window and a background worker.
//! It opens no ports, except a temporary one on 127.0.0.1 while the user
//! authorises an account in the browser.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use mailherd_service::{
    BrowserOpener, DisconnectResult, ImapRequest, InventoryDetail, OverviewItem, Rule,
    RuleSimulation, Secret, Service, ServiceError, SystemBrowser, open_service, reset_data,
};
use serde::Serialize;
use std::fs::File;
use std::io::Read;
use std::time::{Duration, Instant};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, RunEvent, State, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};

/// Google's file is well under 1 KiB.
const MAX_CLIENT_FILE: u64 = 64 * 1024;
/// Time to give up a connection in progress when leaving.
const EXIT_WAIT: Duration = Duration::from_secs(5);

/// The only pages the window may open.
const PAGES: [(&str, &str); 4] = [
    (
        "project",
        "https://console.cloud.google.com/auth/overview/personal",
    ),
    (
        "api",
        "https://console.cloud.google.com/apis/library/gmail.googleapis.com",
    ),
    ("connections", "https://myaccount.google.com/connections"),
    (
        "outlook-connections",
        "https://account.live.com/consent/Manage",
    ),
];

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Overview {
    items: Vec<OverviewItem>,
    authorizing: bool,
    authorizing_provider: Option<&'static str>,
    outlook_available: bool,
}

#[tauri::command(async)]
fn overview(service: State<'_, Service>) -> Result<Overview, ServiceError> {
    Ok(Overview {
        items: service.overview()?,
        authorizing: service.authorizing(),
        authorizing_provider: service.authorizing_provider(),
        outlook_available: service.outlook_available(),
    })
}

/// Read-only: senders and months of one account, or of all of them added up.
#[tauri::command(async)]
fn detail(
    service: State<'_, Service>,
    account: Option<String>,
    query: Option<String>,
) -> Result<InventoryDetail, ServiceError> {
    service.detail(account.as_deref(), query.as_deref())
}

/// Read-only: what these rules would propose. Nothing is stored or carried out.
#[tauri::command(async)]
fn simulate_rules(
    service: State<'_, Service>,
    account: &str,
    rules: Vec<Rule>,
) -> Result<RuleSimulation, ServiceError> {
    service.simulate_rules(account, rules)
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
fn add_imap(
    service: State<'_, Service>,
    address: String,
    host: String,
    username: Option<String>,
    password: String,
    account: Option<String>,
) -> Result<(), ServiceError> {
    let request = ImapRequest {
        address,
        host,
        username: username.filter(|value| !value.is_empty()),
        password: Secret::new(password),
    };
    service.add_imap(request, account.as_deref()).map(|_| ())
}

#[tauri::command(async)]
fn add_outlook(
    app: AppHandle,
    service: State<'_, Service>,
    account: Option<&str>,
) -> Result<(), ServiceError> {
    let added = service.add_outlook(account);
    // The browser is in front, or the window was closed meanwhile.
    show(&app);
    added.map(|_| ())
}

/// One connection at a time: this cancels the one in progress, of any provider.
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

/// Whether the provider revoked the access, or null if it cannot be known.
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

fn finish_service(app: &AppHandle, service: Service) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if service.startup().is_err() {
            fatal(&handle);
            return;
        }
        let _ = handle.manage(service);
        if tray(&handle).is_err() {
            fatal(&handle);
            return;
        }
        show(&handle);
    });
}

fn fatal(app: &AppHandle) {
    let handle = app.clone();
    app.dialog()
        .message("MailHerd no ha podido terminar de abrirse. Ciérralo y vuelve a intentarlo.")
        .title("MailHerd")
        .buttons(MessageDialogButtons::OkCustom("Cerrar".into()))
        .show(move |_| {
            handle.exit(1);
        });
}

const START_AGAIN: &str = "Empezar de nuevo";

fn report_open_error(app: &AppHandle, error: ServiceError) {
    if error.offers_database_reset() {
        let message = "La clave guardada en este equipo no abre los inventarios. No se ha modificado nada. ¿Quieres empezar de nuevo?\n\nSe borrarán los inventarios y los accesos guardados. Tu correo no cambia y podrás volver a leerlo. Después, revisa también los permisos de MailHerd en tu cuenta de Google.";
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            // The first button is the default one, so Enter keeps everything.
            let answer = rfd::AsyncMessageDialog::new()
                .set_title("MailHerd")
                .set_description(message)
                .set_level(rfd::MessageLevel::Warning)
                .set_buttons(rfd::MessageButtons::OkCancelCustom(
                    "Cerrar".into(),
                    START_AGAIN.into(),
                ))
                .show();
            std::thread::spawn(move || {
                // Only that button deletes: dismissing the dialog answers Cancel.
                if tauri::async_runtime::block_on(answer)
                    != rfd::MessageDialogResult::Custom(START_AGAIN.into())
                {
                    handle.exit(0);
                    return;
                }
                let opened = handle
                    .path()
                    .app_local_data_dir()
                    .map_err(|_| ServiceError::Storage)
                    .and_then(|data| reset_data(&data).and_then(|()| open_service(&data)));
                match opened {
                    Ok(service) => finish_service(&handle, service),
                    Err(_) => fatal(&handle),
                }
            });
        });
    } else {
        let message = if error == ServiceError::DatabaseKeyTemporary {
            "No se ha podido leer la clave del inventario ahora mismo. No se ha borrado nada. Cierra MailHerd y vuelve a abrirlo para intentarlo de nuevo."
        } else {
            "No se ha podido abrir el inventario. No se ha borrado nada. Cierra MailHerd y vuelve a abrirlo."
        };
        let handle = app.clone();
        app.dialog()
            .message(message)
            .title("MailHerd")
            .buttons(MessageDialogButtons::OkCustom("Cerrar".into()))
            .show(move |_| {
                handle.exit(1);
            });
    }
}

fn main() {
    tauri::Builder::default()
        // First, so that a second launch ends before touching the store.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if app.try_state::<Service>().is_some() {
                show(app);
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            overview,
            detail,
            simulate_rules,
            setup_sample,
            remove_samples,
            add_gmail,
            add_imap,
            add_outlook,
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
            match open_service(&data) {
                Ok(service) => finish_service(app.handle(), service),
                Err(error) => report_open_error(app.handle(), error),
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("MailHerd could not start")
        .run(|app, event| {
            // Leaving in the middle of a connection would lose sight of its grant.
            if let RunEvent::Exit = event
                && let Some(service) = app.try_state::<Service>()
            {
                let _ = service.cancel_authorization();
                let limit = Instant::now() + EXIT_WAIT;
                while service.authorizing() && Instant::now() < limit {
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            // Closing the window keeps the tray icon. Only an explicit exit has a code.
            if let RunEvent::ExitRequested {
                code: None, api, ..
            } = event
            {
                api.prevent_exit();
            }
        });
}
