mod download;

use download::{AppSettings, DownloadManager, DownloadProgress, DownloadTaskInfo};
use std::sync::Arc;
use tauri::Emitter;
use tokio::sync::{mpsc, RwLock};

pub struct AppState {
    manager: Arc<RwLock<Option<DownloadManager>>>,
}

#[tauri::command]
async fn create_download_task(
    url: String,
    file_name: Option<String>,
    save_path: Option<String>,
    state: tauri::State<'_, AppState>,
) -> Result<DownloadTaskInfo, String> {
    let manager = state.manager.read().await;
    let manager = manager.as_ref().ok_or("Manager not initialized")?;

    let auto_start = manager.get_auto_start().await;
    let task = manager
        .create_task(url, file_name, save_path)
        .await
        .map_err(|e| e.to_string())?;

    if auto_start {
        let task_id = task.id.clone();
        drop(manager);
        let manager = state.manager.read().await;
        if let Some(m) = manager.as_ref() {
            m.start_download(&task_id).await.map_err(|e| e.to_string())?;
        }
    }

    Ok(task)
}

#[tauri::command]
async fn start_download(
    task_id: String,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let manager = state.manager.read().await;
    let manager = manager.as_ref().ok_or("Manager not initialized")?;

    manager
        .start_download(&task_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn pause_download(
    task_id: String,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let manager = state.manager.read().await;
    let manager = manager.as_ref().ok_or("Manager not initialized")?;

    manager.pause_download(&task_id).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn resume_download(
    task_id: String,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let manager = state.manager.read().await;
    let manager = manager.as_ref().ok_or("Manager not initialized")?;

    manager.resume_download(&task_id).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn cancel_download(
    task_id: String,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let manager = state.manager.read().await;
    let manager = manager.as_ref().ok_or("Manager not initialized")?;

    manager.cancel_download(&task_id).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn get_all_tasks(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<DownloadTaskInfo>, String> {
    let manager = state.manager.read().await;
    let manager = manager.as_ref().ok_or("Manager not initialized")?;

    Ok(manager.get_all_tasks().await)
}

#[tauri::command]
async fn get_task(
    task_id: String,
    state: tauri::State<'_, AppState>,
) -> Result<Option<DownloadTaskInfo>, String> {
    let manager = state.manager.read().await;
    let manager = manager.as_ref().ok_or("Manager not initialized")?;

    Ok(manager.get_task(&task_id).await)
}

#[tauri::command]
async fn get_settings(
    state: tauri::State<'_, AppState>,
) -> Result<AppSettings, String> {
    let manager = state.manager.read().await;
    let manager = manager.as_ref().ok_or("Manager not initialized")?;

    Ok(manager.get_settings().await)
}

#[tauri::command]
async fn update_settings(
    settings: AppSettings,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let manager = state.manager.read().await;
    let manager = manager.as_ref().ok_or("Manager not initialized")?;

    manager.update_settings(settings).await;
    Ok(())
}

#[tauri::command]
async fn set_default_path(
    path: String,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let manager = state.manager.read().await;
    let manager = manager.as_ref().ok_or("Manager not initialized")?;

    manager.set_default_path(path).await;
    Ok(())
}

#[tauri::command]
async fn get_default_path(
    state: tauri::State<'_, AppState>,
) -> Result<String, String> {
    let manager = state.manager.read().await;
    let manager = manager.as_ref().ok_or("Manager not initialized")?;

    Ok(manager.get_default_path().await)
}

#[tauri::command]
async fn set_auto_start(
    auto_start: bool,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let manager = state.manager.read().await;
    let manager = manager.as_ref().ok_or("Manager not initialized")?;

    manager.set_auto_start(auto_start).await;
    Ok(())
}

#[tauri::command]
async fn get_auto_start(
    state: tauri::State<'_, AppState>,
) -> Result<bool, String> {
    let manager = state.manager.read().await;
    let manager = manager.as_ref().ok_or("Manager not initialized")?;

    Ok(manager.get_auto_start().await)
}

#[tauri::command]
async fn set_max_threads(
    max_threads: usize,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let manager = state.manager.read().await;
    let manager = manager.as_ref().ok_or("Manager not initialized")?;

    manager.set_max_threads(max_threads).await;
    Ok(())
}

#[tauri::command]
async fn get_max_threads(
    state: tauri::State<'_, AppState>,
) -> Result<usize, String> {
    let manager = state.manager.read().await;
    let manager = manager.as_ref().ok_or("Manager not initialized")?;

    Ok(manager.get_max_threads().await)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let (progress_tx, mut progress_rx) = mpsc::channel::<DownloadProgress>(100);
    let manager = Arc::new(RwLock::new(None::<DownloadManager>));

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState {
            manager: manager.clone(),
        })
        .setup(move |app| {
            let app_handle = app.handle().clone();
            let dm = DownloadManager::new(progress_tx);
            
            let mgr = manager.clone();
            tauri::async_runtime::spawn(async move {
                *mgr.write().await = Some(dm);
            });

            tauri::async_runtime::spawn(async move {
                while let Some(progress) = progress_rx.recv().await {
                    let _ = app_handle.emit("download-progress", progress);
                }
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            create_download_task,
            start_download,
            pause_download,
            resume_download,
            cancel_download,
            get_all_tasks,
            get_task,
            get_settings,
            update_settings,
            set_default_path,
            get_default_path,
            set_auto_start,
            get_auto_start,
            set_max_threads,
            get_max_threads
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
