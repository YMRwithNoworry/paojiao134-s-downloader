use super::engine::{ActiveDownload, DownloadProgress, DownloadStatus, DownloadTaskInfo, FastDownloadEngine};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{mpsc, RwLock};

pub type TaskId = String;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub default_download_path: String,
    pub auto_start_download: bool,
    pub max_threads: usize,
}

impl Default for AppSettings {
    fn default() -> Self {
        let default_path = dirs::download_dir()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| ".".to_string());

        Self {
            default_download_path: default_path,
            auto_start_download: true,
            max_threads: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppState {
    pub tasks: HashMap<TaskId, DownloadTaskInfo>,
    pub settings: AppSettings,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            tasks: HashMap::new(),
            settings: AppSettings::default(),
        }
    }
}

pub struct DownloadState {
    pub app_state: Arc<RwLock<AppState>>,
    pub active_downloads: Arc<RwLock<HashMap<TaskId, Arc<ActiveDownload>>>>,
    pub progress_sender: mpsc::Sender<DownloadProgress>,
}

impl DownloadState {
    pub fn new(progress_sender: mpsc::Sender<DownloadProgress>) -> Self {
        Self {
            app_state: Arc::new(RwLock::new(AppState::default())),
            active_downloads: Arc::new(RwLock::new(HashMap::new())),
            progress_sender,
        }
    }

    pub async fn add_task(&self, task: DownloadTaskInfo) {
        let id = task.id.clone();
        self.app_state.write().await.tasks.insert(id, task);
    }

    pub async fn remove_task(&self, id: &str) -> Option<DownloadTaskInfo> {
        self.app_state.write().await.tasks.remove(id)
    }

    pub async fn get_task(&self, id: &str) -> Option<DownloadTaskInfo> {
        self.app_state.read().await.tasks.get(id).cloned()
    }

    pub async fn get_all_tasks(&self) -> Vec<DownloadTaskInfo> {
        self.app_state.read().await.tasks.values().cloned().collect()
    }

    pub async fn update_task(&self, id: &str, f: impl FnOnce(&mut DownloadTaskInfo)) {
        let mut state = self.app_state.write().await;
        if let Some(task) = state.tasks.get_mut(id) {
            f(task);
        }
    }

    pub async fn set_active_download(&self, id: TaskId, download: Arc<ActiveDownload>) {
        self.active_downloads.write().await.insert(id, download);
    }

    pub async fn get_active_download(&self, id: &str) -> Option<Arc<ActiveDownload>> {
        self.active_downloads.read().await.get(id).cloned()
    }

    pub async fn remove_active_download(&self, id: &str) -> Option<Arc<ActiveDownload>> {
        self.active_downloads.write().await.remove(id)
    }

    pub async fn get_settings(&self) -> AppSettings {
        self.app_state.read().await.settings.clone()
    }

    pub async fn update_settings(&self, settings: AppSettings) {
        self.app_state.write().await.settings = settings;
    }

    pub async fn get_default_path(&self) -> String {
        self.app_state.read().await.settings.default_download_path.clone()
    }

    pub async fn set_default_path(&self, path: String) {
        self.app_state.write().await.settings.default_download_path = path;
    }

    pub async fn get_auto_start(&self) -> bool {
        self.app_state.read().await.settings.auto_start_download
    }

    pub async fn set_auto_start(&self, auto_start: bool) {
        self.app_state.write().await.settings.auto_start_download = auto_start;
    }

    pub async fn get_max_threads(&self) -> usize {
        self.app_state.read().await.settings.max_threads
    }

    pub async fn set_max_threads(&self, max_threads: usize) {
        self.app_state.write().await.settings.max_threads = max_threads;
    }
}

pub struct DownloadManager {
    state: Arc<DownloadState>,
}

impl DownloadManager {
    pub fn new(progress_sender: mpsc::Sender<DownloadProgress>) -> Self {
        Self {
            state: Arc::new(DownloadState::new(progress_sender)),
        }
    }

    pub async fn create_task(&self, url: String, file_name: Option<String>, save_path: Option<String>) -> Result<DownloadTaskInfo> {
        let save_path = match save_path {
            Some(p) => p,
            None => self.state.get_default_path().await,
        };
        let file_name = file_name.unwrap_or_default();
        let max_threads = self.state.get_max_threads().await;

        let mut task_info = DownloadTaskInfo::new(url, file_name, save_path);

        let (total_size, supports_range, detected_name) = 
            FastDownloadEngine::get_file_info(&task_info.url)?;

        task_info.total_size = total_size;
        task_info.supports_range = supports_range;

        if task_info.file_name.is_empty() {
            task_info.file_name = detected_name.unwrap_or_else(|| format!("download_{}", task_info.id));
        }

        task_info.chunks = FastDownloadEngine::calculate_chunks_with_max(total_size, supports_range, max_threads);

        self.state.add_task(task_info.clone()).await;

        Ok(task_info)
    }

    pub async fn start_download(&self, task_id: &str) -> Result<()> {
        let task_info = self
            .state
            .get_task(task_id)
            .await
            .context("Task not found")?;

        let max_threads = self.state.get_max_threads().await;
        let mut download = ActiveDownload::new(task_info);
        download.set_max_threads(max_threads);
        let download = Arc::new(download);

        self.state.set_active_download(task_id.to_string(), download.clone()).await;

        let state = self.state.clone();
        let task_id_owned = task_id.to_string();

        tauri::async_runtime::spawn(async move {
            let progress_tx = state.progress_sender.clone();
            if let Err(e) = download.start(progress_tx).await {
                eprintln!("Download error: {}", e);
            }
            state.remove_active_download(&task_id_owned).await;
        });

        Ok(())
    }

    pub async fn pause_download(&self, task_id: &str) -> Result<()> {
        if let Some(download) = self.state.get_active_download(task_id).await {
            download.pause();
            self.state.update_task(task_id, |t| {
                t.status = DownloadStatus::Paused;
            }).await;
        }
        Ok(())
    }

    pub async fn resume_download(&self, task_id: &str) -> Result<()> {
        let task_info = self
            .state
            .get_task(task_id)
            .await
            .context("Task not found")?;

        if task_info.status != DownloadStatus::Paused {
            anyhow::bail!("Task is not paused");
        }

        let max_threads = self.state.get_max_threads().await;
        let mut download = ActiveDownload::new(task_info);
        download.set_max_threads(max_threads);
        let download = Arc::new(download);

        self.state.set_active_download(task_id.to_string(), download.clone()).await;

        let state = self.state.clone();
        let task_id_owned = task_id.to_string();

        tauri::async_runtime::spawn(async move {
            let progress_tx = state.progress_sender.clone();
            if let Err(e) = download.start(progress_tx).await {
                eprintln!("Resume error: {}", e);
            }
            state.remove_active_download(&task_id_owned).await;
        });

        Ok(())
    }

    pub async fn cancel_download(&self, task_id: &str) -> Result<()> {
        self.pause_download(task_id).await?;
        self.state.remove_task(task_id).await;
        Ok(())
    }

    pub async fn get_all_tasks(&self) -> Vec<DownloadTaskInfo> {
        self.state.get_all_tasks().await
    }

    pub async fn get_task(&self, task_id: &str) -> Option<DownloadTaskInfo> {
        self.state.get_task(task_id).await
    }

    pub async fn get_settings(&self) -> AppSettings {
        self.state.get_settings().await
    }

    pub async fn update_settings(&self, settings: AppSettings) {
        self.state.update_settings(settings).await;
    }

    pub async fn set_default_path(&self, path: String) {
        self.state.set_default_path(path).await;
    }

    pub async fn get_default_path(&self) -> String {
        self.state.get_default_path().await
    }

    pub async fn get_auto_start(&self) -> bool {
        self.state.get_auto_start().await
    }

    pub async fn set_auto_start(&self, auto_start: bool) {
        self.state.set_auto_start(auto_start).await;
    }

    pub async fn get_max_threads(&self) -> usize {
        self.state.get_max_threads().await
    }

    pub async fn set_max_threads(&self, max_threads: usize) {
        self.state.set_max_threads(max_threads).await;
    }
}
