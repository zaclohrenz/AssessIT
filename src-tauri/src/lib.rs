mod claude;
mod config;
mod export;
mod posture;
mod submit;
mod vuln;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            // In-app updates: checks the signed manifest on GitHub Releases (see tauri.conf.json).
            #[cfg(desktop)]
            {
                app.handle().plugin(tauri_plugin_updater::Builder::new().build())?;
                app.handle().plugin(tauri_plugin_process::init())?;
            }
            Ok(())
        })
        .manage(claude::ResearchState::default())
        .manage(submit::GraphState::default())
        .manage(posture::PostureState::default())
        .invoke_handler(tauri::generate_handler![
            claude::claude_status,
            claude::research_start,
            claude::research_cancel,
            claude::open_claude_setup,
            submit::post_webhook,
            submit::graph_sign_in_start,
            submit::graph_sign_in_wait,
            submit::graph_status,
            submit::graph_sign_out,
            submit::graph_create_item,
            export::save_xlsx,
            export::save_text_file,
            export::save_binary_file,
            export::open_text_file,
            config::config_source,
            config::fetch_config,
            posture::posture_run,
            posture::posture_cancel,
            posture::posture_load,
            posture::posture_workspace_status,
            posture::posture_workspace_set,
            posture::posture_workspace_clear,
            posture::posture_builtin_clients,
            posture::posture_microsoft_status,
            posture::posture_microsoft_set,
            posture::posture_microsoft_clear,
            posture::posture_aws_status,
            posture::posture_aws_set,
            posture::posture_aws_clear,
            posture::posture_aws_policy,
            posture::posture_pdf,
            vuln::cve_record,
            vuln::kev_lookup,
        ])
        .run(tauri::generate_context!())
        .expect("error while running AssessIT");
}
