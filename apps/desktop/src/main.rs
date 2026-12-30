//! MailHerd desktop app: tray icon, one window and a background worker.
//! It opens no ports. This build only knows fictitious accounts.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use mailherd_engine::{
    AccountInfo, Engine, EngineError, Report, SAMPLE_CUTOFF, SyntheticProvider, storage_retry_delay,
};
use serde::Serialize;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, RunEvent, State, WebviewUrl, WebviewWindowBuilder};

const SAMPLES: [(&str, &str); 4] = [
    ("A", "Personal"),
    ("B", "Trabajo"),
    ("C", "Compras"),
    ("D", "Boletines"),
];
/// Slow on purpose, so an interruption can be tried by hand.
const PAGE_INTERVAL: Duration = Duration::from_secs(4);

struct Desktop {
    engine: Engine,
    wake: Sender<()>,
}

#[derive(Serialize)]
struct Item {
    account: AccountInfo,
    report: Report,
    published: Option<Report>,
}

/// Categorical code for the window. It never carries paths or account data.
fn code(error: EngineError) -> &'static str {
    match error {
        EngineError::Denied => "denied",
        EngineError::Stale | EngineError::Conflict => "changed",
        _ => "storage",
    }
}

#[tauri::command(async)]
fn overview(app: State<'_, Desktop>) -> Result<Vec<Item>, &'static str> {
    let engine = &app.engine;
    let owner = engine.owner_access();
    let items = engine.accounts(&owner).and_then(|accounts| {
        accounts
            .into_iter()
            .map(|account| {
                Ok(Item {
                    report: engine.report(&owner, &account.id)?,
                    published: engine.published(&owner, &account.id)?,
                    account,
                })
            })
            .collect()
    });
    items.map_err(code)
}

#[tauri::command(async)]
fn setup_sample(app: State<'_, Desktop>) -> Result<(), &'static str> {
    let result = ensure_samples(&app.engine).map_err(code);
    // Also after a failure: some accounts may have started.
    let _ = app.wake.send(());
    result
}

fn ensure_samples(engine: &Engine) -> Result<(), EngineError> {
    SAMPLES.iter().try_for_each(|(id, name)| {
        engine.ensure_started(id, name, "synthetic", "sample", SAMPLE_CUTOFF)
    })
}

#[tauri::command(async)]
fn start(app: State<'_, Desktop>, account: &str, request: &str) -> Result<(), &'static str> {
    app.engine
        .start_inventory(account, request, SAMPLE_CUTOFF)
        .map_err(code)?;
    let _ = app.wake.send(());
    Ok(())
}

#[tauri::command(async)]
fn pause(app: State<'_, Desktop>, account: &str) -> Result<(), &'static str> {
    app.engine.pause(account).map(drop).map_err(code)
}

#[tauri::command(async)]
fn resume(app: State<'_, Desktop>, account: &str) -> Result<(), &'static str> {
    app.engine.resume(account).map_err(code)?;
    let _ = app.wake.send(());
    Ok(())
}

#[tauri::command]
fn quit(app: AppHandle) {
    app.exit(0);
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Reads one page of every account per round and sleeps when nothing is left.
fn work(engine: Engine, wake: Receiver<()>) {
    let owner = engine.owner_access();
    let mut failures: u32 = 0;
    loop {
        let accounts = engine.accounts(&owner);
        // A storage error may be temporary, so it also asks for another round.
        let mut failed = matches!(&accounts, Err(EngineError::Storage(_)));
        let mut pending = accounts.is_err();
        for account in accounts.unwrap_or_default() {
            let mut provider = SyntheticProvider::csv(&account.id);
            pending |= match engine.step_with_clock(&account.id, &mut provider, now) {
                Ok(report) => matches!(report.status.as_str(), "pending" | "partial" | "waiting"),
                Err(error) => {
                    let storage = matches!(error, EngineError::Storage(_));
                    failed |= storage;
                    storage
                }
            };
        }
        if failed {
            failures = failures.saturating_add(1);
        } else {
            failures = 0;
        }
        let woken = if failed {
            wake.recv_timeout(storage_retry_delay(failures))
        } else if pending {
            wake.recv_timeout(PAGE_INTERVAL)
        } else {
            wake.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        if woken == Err(RecvTimeoutError::Disconnected) {
            return;
        }
    }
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
        .invoke_handler(tauri::generate_handler![
            overview,
            setup_sample,
            start,
            pause,
            resume,
            quit
        ])
        .setup(|app| {
            let engine = Engine::open(app.path().app_local_data_dir()?.join("mailherd.sqlite"))?;
            engine.recover()?;
            if !engine.accounts(&engine.owner_access())?.is_empty() {
                // Completes a setup that a closed process left halfway.
                ensure_samples(&engine)?;
            }
            let worker = engine.handle()?;
            let (wake, wakes) = channel();
            app.manage(Desktop { engine, wake });
            std::thread::spawn(move || work(worker, wakes));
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
