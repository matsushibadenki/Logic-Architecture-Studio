#[tauri::command]
pub async fn save_netlist(
    webview: tauri::Webview,
    root: tauri::State<'_, super::CoreRoot>,
    job_id: String,
) -> Result<bool, String> {
    #[cfg(target_os = "macos")]
    {
        let root = root.0.clone();
        let source = tauri::async_runtime::spawn_blocking(move || {
            let metadata = studio_service::call(
                &root,
                &studio_service::Request {
                    method: "synthesis.netlist".into(),
                    args: serde_json::json!({"id":job_id}),
                    actor: "gui".into(),
                },
            )?;
            let path = metadata["path"].as_str().ok_or("Missing netlist path")?;
            studio_service::netlist::open(std::path::Path::new(path))
        })
        .await
        .map_err(|error| error.to_string())??;
        let parent = webview.window();
        let Some(destination) = rfd::AsyncFileDialog::new()
            .set_parent(&parent)
            .set_file_name("netlist.json")
            .add_filter("JSON", &["json"])
            .save_file()
            .await
        else {
            return Ok(false);
        };
        tauri::async_runtime::spawn_blocking(move || save_copy(source, destination.path()))
            .await
            .map_err(|error| error.to_string())??;
        Ok(true)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (webview, root, job_id);
        Err("Native netlist export is available on macOS".into())
    }
}

#[cfg(target_os = "macos")]
fn save_copy(mut source: std::fs::File, destination: &std::path::Path) -> Result<(), String> {
    use std::fs;
    let parent = destination.parent().ok_or("Missing save directory")?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| error.to_string())?
        .as_nanos();
    let temp = parent.join(format!(".las-netlist-{}-{stamp}.tmp", std::process::id()));
    let mut file = fs::File::create_new(&temp).map_err(|error| error.to_string())?;
    let result = std::io::copy(&mut source, &mut file)
        .and_then(|_| file.sync_all())
        .and_then(|()| fs::rename(&temp, destination));
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result.map_err(|error| error.to_string())
}
