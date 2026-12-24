use std::{env, time::Instant};
use tauri::{Emitter, Manager, RunEvent, WindowEvent};

// Drive instance IPC on Tauri's runtime, including shutdown from its callback.
#[cfg(target_os = "linux")]
use zbus as _;

use crate::{
    local_pool, platform,
    tray::{AppState, build_tray, close_main_window},
};

mod commands;
mod instance_command;

use commands::*;
use instance_command::InstanceCommand;
use local_pool::accounts::authority::ExitAction;
pub fn run() {
    let started = Instant::now();
    let args: Vec<String> = env::args().collect();
    let command = InstanceCommand::parse(&args);
    let invoke_desktop = desktop_commands();
    let context = tauri::generate_context!();
    #[cfg(debug_assertions)]
    let context = {
        let mut context = context;
        context.config_mut().identifier.push_str(".dev");
        context
    };
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            let command = InstanceCommand::parse(&args);
            if command != InstanceCommand::OpenWindow {
                // A client launch racing a manual start must not wake the UI.
                if command.targets(std::process::id()) {
                    app.state::<AppState>().request_exit();
                    app.exit(0);
                }
                return;
            }
            if app.state::<AppState>().defer_window_during_startup() {
                return;
            }
            let shown_at = Instant::now();
            crate::tray::show_main_window(app);
            if let Some(desktop_state) = app.try_state::<local_pool::DesktopState>() {
                let _ = desktop_state.record_performance(
                    "window",
                    shown_at.elapsed().as_secs_f64() * 1_000.0,
                    Some("warm"),
                );
            }
        }))
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(AppState::new())
        .setup(move |app| {
            // A shutdown helper with no existing primary exits without opening
            // storage, starting a gateway or replacing the diagnostic session.
            if matches!(
                command,
                InstanceCommand::ShutdownForUpdate(_) | InstanceCommand::InvalidShutdown
            ) {
                app.state::<AppState>().request_exit();
                app.handle()
                    .exit(if command == InstanceCommand::InvalidShutdown {
                        2
                    } else {
                        0
                    });
                return Ok(());
            }
            setup_desktop(app, started, command == InstanceCommand::StartInTray)
        })
        .on_window_event(on_main_window_event)
        .invoke_handler(move |invoke| {
            if crate::tray::is_main_window_label(invoke.message.webview_ref().label()) {
                invoke_desktop(invoke)
            } else {
                invoke.resolver.reject("desktop_window_forbidden");
                true
            }
        })
        .build(context)
        .expect("failed to build Zenith Relay");

    app.run(on_app_event);
}

fn setup_desktop(
    app: &mut tauri::App<tauri::Wry>,
    started: Instant,
    start_in_tray: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let app_handle = app.handle().clone();
    #[cfg(windows)]
    crate::launcher::client_start::take_over(&app_handle);
    if let Err(error) = platform::resolve_codex_home() {
        crate::diagnostics::record_error(
            "desktop-startup",
            Some("codex_home_unavailable"),
            &error,
            &[],
        );
        return Err(std::io::Error::other(error).into());
    }
    let relay_root = match platform::relay_dir(&app_handle) {
        Ok(resolved_relay_root) => resolved_relay_root,
        Err(error) => {
            crate::diagnostics::record_error(
                "desktop-startup",
                Some("relay_path_unavailable"),
                &error,
                &[],
            );
            return Err(std::io::Error::other(error).into());
        }
    };
    #[cfg(all(target_os = "linux", not(debug_assertions)))]
    platform::adopt_linux_root(&relay_root).map_err(std::io::Error::other)?;
    // Preferences, local CA, diagnostics and WebView must see the same
    // migrated layout on the very first launch after an upgrade.
    let storage_started = Instant::now();
    local_pool::prepare_storage(&relay_root)
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    let directory_ready = storage_started.elapsed();
    crate::diagnostics::initialize(&relay_root);
    if let Err(code) = crate::launcher::hosted_device::local_ca::initialize(&relay_root) {
        crate::diagnostics::record_error(
            "desktop-startup",
            Some(code),
            "Invalid local Hosted CA configuration",
            &[],
        );
    }
    #[cfg(windows)]
    if let Err(code) = zenith_relay_windows_power::start() {
        crate::diagnostics::record_error(
            "desktop-startup",
            Some("power_notifications_unavailable"),
            "Could not subscribe to Windows power notifications",
            &[("win32_code", code.to_string())],
        );
    }
    crate::launcher::settings::initialize(&relay_root);
    platform::localization::initialize(&relay_root);
    let initialized_state = match local_pool::initialize(&app_handle, relay_root, directory_ready) {
        Ok(initialized_state) => initialized_state,
        Err(error) => {
            crate::diagnostics::record_error(
                "desktop-startup",
                Some("local_pool_initialize_failed"),
                &error.message,
                &[],
            );
            return Err(std::io::Error::other(error.to_string()).into());
        }
    };
    app.manage(initialized_state);
    crate::launcher::application_proxy::watch(app_handle.clone());
    local_pool::start_client_auth_watchdog(app_handle.clone());
    let native_startup_ms = started.elapsed().as_secs_f64() * 1_000.0;
    let desktop_state = app.state::<local_pool::DesktopState>();
    let _ = desktop_state.record_performance("native_startup", native_startup_ms, Some("cold"));
    if !start_in_tray {
        crate::tray::create_main_window(&app_handle)?;
        let window_ms = started.elapsed().as_secs_f64() * 1_000.0;
        let _ = desktop_state.record_performance("window", window_ms, Some("cold"));
    }
    local_pool::background::start(app_handle.clone());
    if crate::diagnostics::is_debug_enabled() {
        let state = desktop_state.inner().clone();
        tauri::async_runtime::spawn_blocking(move || {
            crate::diagnostics::memory::record_snapshot(&state, "startup");
        });
    }
    let app_state = app.state::<AppState>();
    build_tray(&app_handle, &app_state)?;
    if app_state.finish_startup() && start_in_tray {
        crate::tray::show_main_window(&app_handle);
    }
    crate::portable_update::acknowledge_startup();
    tauri::async_runtime::spawn(async move {
        let desktop_state = app_handle.state::<local_pool::DesktopState>();
        if local_pool::commands::gateway::lifecycle::start_if_enabled(&desktop_state)
            .await
            .is_err()
        {
            crate::diagnostics::record_error(
                "gateway-runtime",
                Some("gateway_auto_start_failed"),
                "Local API startup did not complete. Check the Local API status.",
                &[],
            );
        }
        // The WebView may have observed Starting. Publish both outcomes.
        let _ = app_handle.emit("zenith-state-changed", ());
        crate::tray::refresh_tray(&app_handle).await;
    });
    Ok(())
}

fn on_main_window_event(window: &tauri::Window<tauri::Wry>, event: &WindowEvent) {
    if !crate::tray::is_main_window_label(window.label()) {
        return;
    }
    if let WindowEvent::CloseRequested { api, .. } = event {
        api.prevent_close();
        close_main_window(window.app_handle());
    }
    match event {
        WindowEvent::Destroyed => {
            #[cfg(windows)]
            local_pool::commands::oauth::close_embedded_sign_in();
            crate::launcher::hosted_device::admin_window::discard();
        }
        WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
            crate::launcher::hosted_device::admin_window::resize(window);
        }
        _ => {}
    }
}

fn on_app_event(app_handle: &tauri::AppHandle<tauri::Wry>, event: RunEvent) {
    match event {
        RunEvent::ExitRequested { api, code, .. } => {
            let app_state = app_handle.state::<AppState>();
            let prevent = code.is_none() && app_state.should_prevent_exit();
            crate::diagnostics::breadcrumb(
                "desktop",
                if prevent {
                    "exit_requested_prevented"
                } else {
                    "exit_requested"
                },
                &[(
                    "code",
                    code.map_or_else(|| "none".to_string(), |exit_code| exit_code.to_string()),
                )],
            );
            if prevent {
                api.prevent_exit();
                return;
            }
            if let Some(state) = app_handle.try_state::<local_pool::DesktopState>() {
                match state.renewals.request_exit() {
                    ExitAction::Proceed => {}
                    // Tauri ignores prevent_exit for a requested restart.
                    _ if code == Some(tauri::RESTART_EXIT_CODE) => {
                        state.renewals.wait_for_exit();
                    }
                    ExitAction::AlreadyWaiting => api.prevent_exit(),
                    ExitAction::Wait => {
                        api.prevent_exit();
                        let renewals = state.renewals.clone();
                        let app = app_handle.clone();
                        tauri::async_runtime::spawn_blocking(move || {
                            if renewals.wait_for_exit() {
                                app.exit(code.unwrap_or_default());
                            }
                        });
                    }
                }
            }
        }
        RunEvent::Exit => {
            // Some native exits arrive without a preventable exit request.
            if let Some(state) = app_handle.try_state::<local_pool::DesktopState>()
                && state.renewals.request_exit() != ExitAction::Proceed
            {
                state.renewals.wait_for_exit();
            }
            crate::diagnostics::shutdown();
        }
        _ => {}
    }
}

fn desktop_commands() -> impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        get_platform,
        get_system_locale,
        set_ui_language,
        crate::platform::appearance::get_appearance_preferences,
        crate::platform::appearance::save_appearance_preferences,
        crate::launcher::launch_application,
        #[cfg(windows)]
        crate::launcher::client_start::get_client_start,
        #[cfg(windows)]
        crate::launcher::client_start::set_client_start,
        crate::launcher::hosted_device::open_hosted_admin,
        crate::launcher::hosted_device::account_move::local_account_move_status,
        crate::launcher::hosted_device::account_move::move_local_accounts,
        crate::launcher::hosted_device::place_hosted_admin,
        crate::launcher::hosted_device::set_hosted_admin_appearance,
        crate::launcher::hosted_device::navigate_hosted_admin,
        crate::launcher::hosted_device::close_hosted_admin,
        crate::launcher::hosted_device::get_hosted_device,
        crate::launcher::hosted_device::prepare_hosted_device,
        crate::launcher::hosted_device::forget_hosted_device,
        crate::launcher::hosted_device::read_hosted_connections,
        crate::launcher::hosted_device::prepare_hosted_pool_change,
        crate::launcher::hosted_device::read_hosted_access,
        crate::launcher::hosted_device::read_hosted_overview,
        crate::launcher::hosted_device::read_hosted_usage,
        crate::launcher::hosted_device::copy::list_hosted_copy_sources,
        crate::launcher::hosted_device::copy::get_hosted_copy,
        crate::launcher::hosted_device::copy::save_hosted_copy_review,
        crate::launcher::hosted_device::copy::prepare_hosted_copy,
        crate::launcher::hosted_device::copy::hosted_copy_status,
        crate::launcher::hosted_device::copy::confirm_hosted_copy,
        crate::launcher::hosted_device::copy::clear_hosted_copy,
        crate::launcher::settings::get_application_launch_path,
        crate::launcher::settings::set_application_launch_path,
        crate::launcher::settings::pick_application_launch_path,
        crate::launcher::connection::get_application_connection,
        crate::launcher::connection::check_application_connection,
        crate::launcher::connection::set_application_connection,
        crate::portable_update::get_portable_update_target,
        crate::portable_update::install_portable_update,
        open_api_key_page,
        local_pool::commands::state::get_local_runtime_state,
        local_pool::commands::state::get_local_runtime_order,
        local_pool::commands::state::record_local_performance_sample,
        local_pool::commands::connections::edit::create_local_source,
        local_pool::commands::connections::edit::local_key_connectors,
        local_pool::commands::connections::edit::bind_local_source_connector,
        local_pool::commands::connections::edit::set_local_subscription_reserve,
        local_pool::commands::connections::edit::set_local_subscription_cost,
        local_pool::commands::connections::openrouter::begin_openrouter_sign_in,
        local_pool::commands::connections::openrouter::cancel_openrouter_sign_in,
        local_pool::commands::connections::openrouter::finish_openrouter_sign_in,
        local_pool::commands::connections::device::begin_huggingface_sign_in,
        local_pool::commands::connections::vertex::connect_vertex_service_account,
        local_pool::commands::connections::device::cancel_huggingface_sign_in,
        local_pool::commands::connections::device::poll_huggingface_sign_in,
        local_pool::commands::connections::local_authorization_methods,
        local_pool::commands::connections::partner::local_partner_connectors,
        local_pool::commands::connections::partner::begin_partner_sign_in,
        local_pool::commands::connections::partner::advance_partner_sign_in,
        local_pool::commands::connections::partner::cancel_partner_sign_in,
        local_pool::commands::connections::github::local_personal_connectors,
        local_pool::commands::connections::github::begin_github_sign_in,
        local_pool::commands::connections::github::poll_github_sign_in,
        local_pool::commands::connections::github::cancel_github_sign_in,
        local_pool::commands::connections::github::github_profile,
        local_pool::commands::connections::github::github_profiles,
        local_pool::commands::connections::github::select_github_profile,
        local_pool::commands::connections::github::copilot::github_copilot_inventory,
        local_pool::commands::connections::github::disconnect_github,
        local_pool::commands::connections::edit::update_local_source,
        local_pool::commands::connections::edit::set_local_source_enabled,
        local_pool::commands::connections::edit::delete_local_source,
        local_pool::commands::connections::edit::rotate_local_source_key,
        local_pool::commands::connections::inspect::local_source_authorization,
        local_pool::commands::connections::inspect::check_local_source_connection,
        local_pool::commands::connections::inspect::refresh_local_source_data,
        local_pool::commands::connections::inspect::get_local_source_stats,
        local_pool::accounts::import_orchestrator::preview_local_account_import_text,
        local_pool::accounts::import_orchestrator::preview_local_account_import_files,
        local_pool::accounts::import_orchestrator::cancel_local_account_import,
        local_pool::accounts::import_orchestrator::confirm_local_account_import,
        local_pool::accounts::export_ops::reveal_local_account_identity,
        local_pool::accounts::login::reveal_local_account_login,
        local_pool::accounts::login::update_local_account_login,
        local_pool::accounts::login::draft::reveal_local_login_draft,
        local_pool::accounts::login::draft::save_local_login_draft,
        local_pool::accounts::login::preview_totp_code,
        local_pool::accounts::login::fetch_login_email_code,
        local_pool::accounts::export_ops::export_local_accounts,
        local_pool::accounts::protected_transfer::get_export_protection,
        local_pool::accounts::protected_transfer::set_export_protection,
        local_pool::accounts::mutations::edit::update_local_account,
        local_pool::accounts::mutations::edit::local_account_price_reference,
        local_pool::accounts::mutations::edit::local_model_sale_quotes,
        local_pool::accounts::mutations::edit::set_local_pool_sale_discounts,
        local_pool::accounts::mutations::edit::set_local_account_proxy,
        local_pool::commands::proxies::get_local_proxy_pool,
        local_pool::commands::proxies::check_local_stored_proxy,
        local_pool::commands::proxies::test_local_stored_proxy_speed,
        local_pool::commands::proxies::cancel_local_proxy_speed,
        local_pool::commands::proxies::get_local_proxy_speed_history,
        local_pool::commands::proxies::check_local_proxy_reputation,
        local_pool::commands::proxies::rename_local_stored_proxy,
        local_pool::commands::proxies::import_local_proxy_pool,
        local_pool::commands::proxies::export_local_proxy_pool,
        local_pool::commands::proxies::import_local_protected_proxy_pool,
        local_pool::commands::proxies::export_local_proxy_pool_text,
        local_pool::commands::proxies::delete_local_stored_proxy,
        local_pool::commands::proxies::delete_local_stored_proxies,
        local_pool::commands::proxies::assign_local_stored_proxy,
        local_pool::commands::proxies::set_local_stored_proxy_accounts,
        local_pool::commands::proxies::assign_free_local_account_proxies,
        local_pool::accounts::mutations::edit::set_local_account_enabled,
        local_pool::accounts::mutations::quota_limits::update_local_account_quota_limit,
        local_pool::commands::account_routes::local_account_route_candidates,
        local_pool::commands::account_routes::select_local_account_route,
        local_pool::commands::account_routes::detach_local_account_route,
        local_pool::accounts::mutations::delete::delete_local_account,
        local_pool::accounts::mutations::delete::delete_local_accounts,
        local_pool::accounts::mutations::delete::trash::list_local_account_trash,
        local_pool::accounts::mutations::delete::trash::trash_local_accounts,
        local_pool::accounts::mutations::delete::trash::restore_local_account_trash,
        local_pool::accounts::mutations::delete::trash::purge_local_account_trash,
        local_pool::accounts::quota_refresh::refresh_local_account_quota,
        local_pool::accounts::quota_refresh::refresh_local_account_quotas,
        local_pool::accounts::reset_credits::consume_local_reset_credit,
        local_pool::commands::oauth::start_codex_oauth,
        local_pool::commands::oauth::device::start_codex_device_login,
        local_pool::commands::oauth::device::codex_device_login_status,
        local_pool::commands::oauth::resume_codex_oauth,
        #[cfg(windows)]
        local_pool::commands::oauth::update_codex_oauth_view,
        local_pool::commands::oauth::cancel_codex_oauth,
        local_pool::commands::oauth::complete_codex_oauth,
        local_pool::commands::automations::create_quota_wake_automation,
        local_pool::commands::automations::update_quota_wake_automation,
        local_pool::commands::automations::set_quota_wake_automation_enabled,
        local_pool::commands::automations::delete_quota_wake_automation,
        local_pool::commands::pool::set_local_pool_membership,
        local_pool::commands::pool::set_local_model_enabled,
        local_pool::commands::pool::set_local_model_reasoning,
        local_pool::commands::pool::set_local_model_service_tier,
        local_pool::commands::pool::set_local_model_context,
        local_pool::commands::pool::get_local_model_profile,
        local_pool::commands::pool::search_local_model_references,
        local_pool::commands::pool::set_local_model_profile,
        local_pool::commands::pool::set_local_model_display_order,
        local_pool::commands::pool::update_local_routing,
        local_pool::commands::gateway::lifecycle::start_local_gateway,
        local_pool::commands::gateway::lifecycle::stop_local_gateway,
        local_pool::commands::gateway::lifecycle::restart_local_gateway,
        local_pool::commands::gateway::lifecycle::update_local_gateway_port,
        local_pool::commands::gateway::network::get_local_network_access,
        local_pool::commands::gateway::network::update_local_network_access,
        local_pool::commands::gateway::lifecycle::reveal_local_gateway_api_key,
        local_pool::commands::gateway::lifecycle::rotate_local_gateway_api_key,
        local_pool::commands::gateway::settings::set_local_common_proxy,
        local_pool::commands::gateway::settings::set_local_codex_background_tasks,
        local_pool::commands::gateway::settings::get_local_codex_memory_model,
        local_pool::commands::gateway::settings::set_local_codex_memory_model,
        local_pool::commands::gateway::settings::set_local_codex_memory_enabled,
        local_pool::commands::gateway::settings::set_local_chatgpt_retry_until_available,
        local_pool::commands::gateway::codex_text_models::set_local_codex_text_models,
        local_pool::commands::gateway::settings::set_local_codex_websockets,
        local_pool::profiles::application_protocol::get_application_upstream_protocol,
        local_pool::profiles::application_protocol::set_application_upstream_protocol,
        local_pool::profiles::application_protocol::set_opencode_transport,
        local_pool::commands::usage::get_local_usage_page,
        local_pool::commands::usage::get_local_weekly_capacity,
        local_pool::commands::usage::get_local_cache_sessions,
        local_pool::commands::usage::clear_local_usage,
        local_pool::commands::profiles::gateway::attach_codex_to_local_gateway,
        local_pool::commands::profiles::gateway::codex_login_matches_import,
        local_pool::commands::profiles::actions::list_codex_profile_snapshots,
        local_pool::commands::profiles::actions::create_codex_profile_snapshot,
        local_pool::commands::profiles::actions::restore_full_codex_profile_snapshot,
        local_pool::commands::profiles::actions::delete_codex_profile_snapshot,
        local_pool::commands::profiles::actions::stop_managed_codex_profile,
        local_pool::commands::profiles::actions::launch_managed_codex_profile,
        local_pool::commands::profiles::actions::launch_codex_account,
        local_pool::commands::profiles::actions::launch_codex_source,
        local_pool::profiles::claude_desktop::get_claude_desktop_status,
        local_pool::profiles::claude_desktop::create_claude_desktop_snapshot,
        local_pool::profiles::claude_desktop::connect_claude_desktop,
        local_pool::profiles::claude_desktop::launch_claude_desktop,
        local_pool::profiles::claude_desktop::restore_claude_desktop,
        local_pool::profiles::opencode::get_opencode_config_status,
        local_pool::profiles::opencode::create_opencode_snapshot,
        local_pool::profiles::opencode::connect_opencode_to_local_gateway,
        local_pool::profiles::opencode::launch_opencode_source,
        local_pool::profiles::opencode::restart_opencode_app,
        local_pool::profiles::opencode::restore_opencode_config,
        local_pool::commands::recovery::get_relay_storage_info,
        local_pool::commands::recovery::recover_local_account,
        local_pool::commands::recovery::open_relay_folder,
        local_pool::commands::recovery::reset_local_pool_data,
        local_pool::commands::recovery::export_usage,
        local_pool::commands::recovery::export_request_diagnostics,
        crate::diagnostics::record_frontend_diagnostic,
        crate::diagnostics::get_diagnostic_settings,
        crate::diagnostics::set_diagnostic_debug_mode,
    ]
}
