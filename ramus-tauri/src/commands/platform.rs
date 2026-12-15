use super::CmdResult;

#[tauri::command]
pub async fn dismiss_keyboard(app: tauri::AppHandle) -> CmdResult<()> {
    #[cfg(target_os = "ios")]
    {
        use tauri_plugin_ramus_ios_bridge::RamusIosBridgeExt;
        app.ramus_ios_bridge()
            .dismiss_keyboard()
            .map_err(|e| e.to_string())?;
    }
    let _ = app;
    Ok(())
}

/// Ask the host to send the fold's state to the page again, as the
/// `ramus-hinge` page event. Only a folding iPhone answers; elsewhere this
/// does nothing and the page keeps its flat default.
#[tauri::command]
pub async fn report_hinge(app: tauri::AppHandle) -> CmdResult<()> {
    #[cfg(target_os = "ios")]
    {
        use tauri_plugin_ramus_ios_bridge::RamusIosBridgeExt;
        app.ramus_ios_bridge()
            .report_hinge()
            .map_err(|e| e.to_string())?;
    }
    let _ = app;
    Ok(())
}

/// Play a named haptic effect. Only the iPhone has any; elsewhere this does
/// nothing.
#[tauri::command]
pub async fn haptic(app: tauri::AppHandle, effect: String, value: Option<f64>) -> CmdResult<()> {
    #[cfg(target_os = "ios")]
    {
        use tauri_plugin_ramus_ios_bridge::RamusIosBridgeExt;
        app.ramus_ios_bridge()
            .haptic(&effect, value)
            .map_err(|e| e.to_string())?;
    }
    let _ = app;
    let _ = effect;
    let _ = value;
    Ok(())
}

#[tauri::command]
pub async fn show_native_search_bar(
    app: tauri::AppHandle,
    initial_query: String,
    top: f64,
    width: f64,
) -> CmdResult<()> {
    #[cfg(target_os = "ios")]
    {
        use tauri_plugin_ramus_ios_bridge::RamusIosBridgeExt;
        app.ramus_ios_bridge()
            .show_native_search_bar(&initial_query, top, width)
            .map_err(|e| e.to_string())?;
    }
    let _ = app;
    let _ = initial_query;
    let _ = top;
    let _ = width;
    Ok(())
}

#[tauri::command]
pub async fn hide_native_search_bar(app: tauri::AppHandle) -> CmdResult<()> {
    #[cfg(target_os = "ios")]
    {
        use tauri_plugin_ramus_ios_bridge::RamusIosBridgeExt;
        app.ramus_ios_bridge()
            .hide_native_search_bar()
            .map_err(|e| e.to_string())?;
    }
    let _ = app;
    Ok(())
}

/// Enter (`true`) or leave the full-screen visualiser's presentation: on
/// iOS the interface turns to landscape and the home indicator auto-hides
/// until it is left, and the screen stays awake while `keep_awake` (a
/// repeat enter updates just that). A no-op elsewhere.
#[tauri::command]
pub async fn set_visualizer_presentation(
    app: tauri::AppHandle,
    active: bool,
    keep_awake: bool,
) -> CmdResult<()> {
    #[cfg(target_os = "ios")]
    {
        use tauri_plugin_ramus_ios_bridge::RamusIosBridgeExt;
        app.ramus_ios_bridge()
            .set_visualizer_presentation(active, keep_awake)
            .map_err(|e| e.to_string())?;
    }
    let _ = (app, active, keep_awake);
    Ok(())
}
