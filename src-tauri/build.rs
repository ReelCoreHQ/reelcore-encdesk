fn main() {
    tauri_build::try_build(
        tauri_build::Attributes::new().app_manifest(
            tauri_build::AppManifest::new().commands(&[
                "backend_status",
                "show_encode",
                "show_settings",
                "restart_backend",
                "get_settings",
                "save_settings",
                "secrets_list",
                "set_secret",
                "test_setting",
                "list_llm_models",
                "detect_hw_encoders",
                "plugins_list",
                "plugin_install",
                "plugin_remove",
                "plugin_cancel",
                "open_dir",
            ]),
        ),
    )
    .expect("failed to run tauri-build");
}
