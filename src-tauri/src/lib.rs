mod about;
mod app_icon;
mod appearance;
mod aws;
mod background;
mod colima_config;
mod commands;
mod compose;
mod diagnostics;
mod engine;
mod error;
mod files;
mod history;
mod hub;
mod kube;
mod login;
mod menu;
mod migrate;
mod models;
mod oci;
mod power;
mod process;
mod registry;
mod reset;
mod runtime;
mod shell;
mod sleep;
mod state;
mod stats;
mod terminal;
mod tray;
mod window;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tauri::{AppHandle, Manager, RunEvent, WindowEvent};

pub fn show_dashboard(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        menu::update_dock(app, None);
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

fn hide_windows(app: &AppHandle) {
    for w in app.webview_windows().values() {
        let _ = w.hide();
    }
}

/// The menu bar's Quit: put the windows away, stop compose stacks in the
/// background (the app stays responsive, so a slow engine, such as a Colima
/// VM that is shutting down, can't make it hang), then exit. Choosing Quit
/// again while that runs exits at once.
pub fn quit(app: &AppHandle) {
    static QUITTING: AtomicBool = AtomicBool::new(false);
    if QUITTING.swap(true, Ordering::SeqCst) {
        compose::skip_shutdown();
        app.exit(0);
        return;
    }
    hide_windows(app);
    menu::update_dock(app, None);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        compose::shutdown(&app, Duration::from_secs(120)).await;
        app.exit(0);
    });
}

pub fn run() {
    process::inherit_login_env();
    let app = tauri::Builder::default()
        // First, so a second launch (e.g. opening the app while the login
        // copy runs) just shows the existing dashboard.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            show_dashboard(app)
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(app_icon::init())
        .invoke_handler(tauri::generate_handler![
            commands::list_providers,
            commands::list_profiles,
            commands::get_selection,
            commands::set_selection,
            commands::get_status,
            commands::vm_action,
            commands::list_images,
            commands::list_containers,
            commands::disk_usage,
            commands::remove_images,
            commands::prune_images,
            commands::prune_build_cache,
            commands::container_action,
            commands::list_volumes,
            commands::create_volume,
            commands::remove_volumes,
            commands::prune_volumes,
            commands::export_volume,
            commands::import_volume,
            commands::clone_volume,
            commands::list_networks,
            commands::create_network,
            commands::remove_networks,
            commands::prune_networks,
            commands::network_connect,
            commands::build_image,
            commands::pull_image,
            commands::push_image,
            commands::tag_image,
            commands::image_details,
            commands::image_ports,
            commands::scout_available,
            commands::scan_image,
            commands::image_packages,
            commands::base_image_advice,
            commands::debug_shell,
            commands::debug_image,
            background::background_get,
            diagnostics::diagnostics_report,
            kube::kube_contexts,
            models::colima_models,
            models::colima_model_pull,
            models::colima_model_run,
            models::colima_model_setup,
            kube::kube_use_context,
            kube::colima_kubernetes_status,
            kube::colima_kubernetes,
            diagnostics::diagnostics_save,
            background::background_set,
            background::background_test_notification,
            hub::hub_search,
            hub::hub_tags,
            oci::registry_tags,
            commands::list_builds,
            commands::remove_builds,
            commands::open_build_record,
            commands::list_builders,
            commands::create_builder,
            commands::remove_builder,
            commands::use_builder,
            commands::save_images,
            commands::load_images,
            commands::commit_container,
            commands::export_container,
            registry::registry_list,
            files::container_files,
            files::container_download,
            files::container_upload,
            registry::registry_login,
            registry::registry_logout,
            commands::get_settings,
            commands::set_preferences,
            commands::sleep_policy_get,
            commands::sleep_policy_set,
            commands::save_preset,
            commands::delete_preset,
            commands::preview_run,
            commands::run_container,
            commands::open_shell,
            commands::image_shell,
            commands::ecr_info,
            commands::colima_config_get,
            commands::colima_config_defaults,
            commands::colima_config_save,
            commands::colima_config_save_raw,
            commands::colima_apply,
            commands::colima_create,
            commands::colima_delete,
            commands::host_info,
            compose::compose_list,
            compose::compose_preview,
            compose::compose_save,
            compose::compose_delete,
            compose::compose_services,
            compose::compose_action,
            compose::compose_logs,
            compose::compose_host_ids,
            compose::compose_expand,
            login::login_item_get,
            login::login_item_set,
            history::history_list,
            history::history_delete,
            history::history_clear,
            commands::colima_data_usage,
            commands::colima_delete_all,
            commands::colima_prune,
            commands::aws_sso_login,
            about::about_info,
            about::close_about,
            shell::shell_start,
            shell::shell_input,
            shell::shell_resize,
            shell::shell_pop_out,
            reset::factory_reset,
            stats::stats_poll,
            stats::container_inspect,
            stats::container_logs,
            window::window_vibrancy,
            appearance::system_accent,
        ])
        .setup(|app| {
            // Carry settings and history over from "Container Desktop".
            if let Ok(dir) = app.path().app_config_dir() {
                migrate::config(&dir);
            }
            let settings = app
                .path()
                .app_config_dir()
                .ok()
                .map(|d| d.join("settings.json"));
            app.manage(state::AppState::new(settings));
            app.manage(shell::ShellSessions::default());
            app.manage(stats::Stats::default());
            app.manage(sleep::SleepActions::default());
            app.manage(background::Background::default());
            power::init(app.handle());
            app.manage(login::Launcher::new(app.handle())?);
            login::refresh(app.handle());
            app.manage(history::History::load(
                app.path()
                    .app_config_dir()
                    .ok()
                    .map(|d| d.join("history.json")),
            ));

            // The dashboard window (created hidden; shown below or from the tray).
            window::build_main(app)?;

            // Menu bar app with a Dock icon and full menu while a window is open.
            menu::install(app.handle())?;

            tray::init(app.handle())?;
            tray::spawn_status_poller(app.handle().clone());
            background::spawn_event_watcher(app.handle().clone());
            // Opened at login: stay in the menu bar and start the provider.
            // Otherwise show the dashboard (created hidden).
            if login::launched_at_login() {
                login::on_login_launch(app.handle());
            } else {
                show_dashboard(app.handle());
            }
            menu::update_dock(app.handle(), None);
            // Registered compose stacks marked to start with the app.
            compose::spawn_autostart(app.handle());
            Ok(())
        })
        .on_window_event(|window, event| match event {
            // Closing the dashboard hides it; the app lives in the menu bar.
            WindowEvent::CloseRequested { api, .. } if window.label() == "main" => {
                api.prevent_close();
                let _ = window.hide();
                menu::update_dock(window.app_handle(), Some("main"));
            }
            WindowEvent::ThemeChanged(theme) => {
                app_icon::theme_changed(window.app_handle(), window.label(), *theme)
            }
            WindowEvent::Destroyed => {
                // A shell window closed: end its session.
                if window.label().starts_with(shell::LABEL_PREFIX) {
                    window
                        .state::<shell::ShellSessions>()
                        .stop(window.app_handle(), window.label());
                }
                menu::update_dock(window.app_handle(), Some(window.label()));
            }
            _ => {}
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    app.run(|app, event| match event {
        // Dock icon clicked.
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => show_dashboard(app),
        // Closing the last window keeps the app in the menu bar; only Quit
        // (which passes an exit code) ends it.
        RunEvent::ExitRequested {
            api, code: None, ..
        } => api.prevent_exit(),
        // Every way of quitting ends here (the app's Quit, the Dock, logging
        // out). Stop or take down compose stacks before the process exits.
        //
        // The menu bar's Quit has already done this without blocking (see
        // `quit`). Other routes (the Dock's Quit, logging out) arrive here
        // directly, on the main thread, so the wait is kept short there.
        RunEvent::Exit if !compose::shut_down() => {
            hide_windows(app);
            tauri::async_runtime::block_on(compose::shutdown(app, Duration::from_secs(20)));
        }
        _ => {}
    });
}
