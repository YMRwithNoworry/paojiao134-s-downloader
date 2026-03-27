use anyhow::Result;
use curl::easy::{Easy, List};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use std::fs::File;
use tokio::sync::{mpsc, RwLock};
use uuid::Uuid;

const DEFAULT_CHUNK_SIZE: u64 = 1024 * 1024;
const MAX_CHUNKS: usize = 64;
const MIN_CHUNK_SIZE: u64 = 256 * 1024;
const MAX_RETRIES: u32 = 5;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadStatus {
    Pending,
    Downloading,
    Paused,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkInfo {
    pub index: usize,
    pub start: u64,
    pub end: u64,
    pub downloaded: u64,
    pub completed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadProgress {
    pub task_id: String,
    pub status: DownloadStatus,
    pub total_size: u64,
    pub downloaded: u64,
    pub speed: u64,
    pub progress_percent: f64,
    pub chunks: Vec<ChunkInfo>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadTaskInfo {
    pub id: String,
    pub url: String,
    pub file_name: String,
    pub save_path: String,
    pub total_size: u64,
    pub downloaded: u64,
    pub status: DownloadStatus,
    pub chunks: Vec<ChunkInfo>,
    pub supports_range: bool,
    pub created_at: String,
    pub error: Option<String>,
}

impl DownloadTaskInfo {
    pub fn new(url: String, file_name: String, save_path: String) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            url,
            file_name,
            save_path,
            total_size: 0,
            downloaded: 0,
            status: DownloadStatus::Pending,
            chunks: Vec::new(),
            supports_range: false,
            created_at: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            error: None,
        }
    }

    pub fn progress(&self) -> f64 {
        if self.total_size == 0 {
            0.0
        } else {
            (self.downloaded as f64 / self.total_size as f64) * 100.0
        }
    }

    pub fn file_path(&self) -> PathBuf {
        PathBuf::from(&self.save_path).join(&self.file_name)
    }

    pub fn temp_file_path(&self) -> PathBuf {
        PathBuf::from(&self.save_path).join(format!("{}.tmp", self.file_name))
    }
}

pub struct FastDownloadEngine;

impl FastDownloadEngine {
    pub fn get_file_info(url: &str) -> Result<(u64, bool, Option<String>)> {
        let mut easy = Easy::new();
        easy.url(url)?;
        easy.nobody(true)?;
        easy.follow_location(true)?;
        easy.connect_timeout(CONNECT_TIMEOUT)?;
        
        let mut headers = List::new();
        headers.append("User-Agent: Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36")?;
        easy.http_headers(headers)?;
        
        easy.perform()?;
        
        let response_code = easy.response_code()?;
        if response_code < 200 || response_code >= 400 {
            anyhow::bail!("HTTP error: {}", response_code);
        }
        
        let content_length = easy.content_length_download().unwrap_or(-1.0);
        let content_length = if content_length > 0.0 { content_length as u64 } else { 0 };
        
        let mut accepts_ranges = false;
        {
            let mut list = List::new();
            list.append("Range: bytes=0-0")?;
            easy.http_headers(list)?;
            
            let mut buf = Vec::new();
            {
                let mut transfer = easy.transfer();
                transfer.write_function(|data| {
                    buf.extend_from_slice(data);
                    Ok(data.len())
                })?;
                transfer.perform()?;
            }
            
            let code = easy.response_code()?;
            if code == 206 {
                accepts_ranges = true;
            }
        }
        
        let file_name = url
            .split('/')
            .last()
            .map(|s| s.split('?').next().unwrap_or("download"))
            .map(|s| {
                let decoded = urlencoding_decode(s);
                if decoded.is_empty() { "download".to_string() } else { decoded }
            });

        Ok((content_length, accepts_ranges, file_name))
    }

    pub fn calculate_chunks(total_size: u64, supports_range: bool) -> Vec<ChunkInfo> {
        Self::calculate_chunks_with_max(total_size, supports_range, 0)
    }

    pub fn calculate_chunks_with_max(total_size: u64, supports_range: bool, max_threads: usize) -> Vec<ChunkInfo> {
        if !supports_range || total_size == 0 {
            return vec![ChunkInfo {
                index: 0,
                start: 0,
                end: total_size.saturating_sub(1),
                downloaded: 0,
                completed: false,
            }];
        }

        let num_chunks = if total_size < MIN_CHUNK_SIZE * 2 {
            1
        } else {
            let optimal = (total_size / DEFAULT_CHUNK_SIZE) as usize;
            let calculated = optimal.min(MAX_CHUNKS).max(2);
            
            if max_threads > 0 {
                calculated.min(max_threads)
            } else {
                calculated
            }
        };

        let chunk_size = total_size / num_chunks as u64;
        let remainder = total_size % num_chunks as u64;

        (0..num_chunks)
            .map(|i| {
                let start = i as u64 * chunk_size;
                let end = if i == num_chunks - 1 {
                    start + chunk_size + remainder - 1
                } else {
                    start + chunk_size - 1
                };
                ChunkInfo {
                    index: i,
                    start,
                    end,
                    downloaded: 0,
                    completed: false,
                }
            })
            .collect()
    }

    pub fn download_chunk(
        url: &str,
        chunk: &mut ChunkInfo,
        file: Arc<Mutex<File>>,
        cancel_flag: &Arc<AtomicBool>,
        progress_tx: &mpsc::Sender<u64>,
    ) -> Result<()> {
        let mut easy = Easy::new();
        easy.url(url)?;
        easy.follow_location(true)?;
        easy.connect_timeout(CONNECT_TIMEOUT)?;
        easy.tcp_keepalive(true)?;
        easy.tcp_keepidle(Duration::from_secs(60))?;
        easy.tcp_keepintvl(Duration::from_secs(30))?;
        easy.buffer_size(512 * 1024)?;
        
        let mut headers = List::new();
        headers.append("User-Agent: Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36")?;
        headers.append("Accept-Encoding: identity")?;
        headers.append("Connection: keep-alive")?;
        
        let range = format!("bytes={}-{}", chunk.start + chunk.downloaded, chunk.end);
        headers.append(&range)?;
        easy.http_headers(headers)?;
        
        let cancel = cancel_flag.clone();
        let progress = progress_tx.clone();
        let downloaded = Arc::new(AtomicU64::new(0));
        let downloaded_clone = downloaded.clone();
        
        {
            let mut f = file.lock();
            f.seek(SeekFrom::Start(chunk.start + chunk.downloaded))?;
        }
        
        easy.write_function(move |data| {
            if cancel.load(Ordering::Relaxed) {
                return Ok(0);
            }
            
            let mut f = file.lock();
            let written = f.write(data).unwrap_or(0);
            let _ = progress.blocking_send(written as u64);
            downloaded_clone.fetch_add(written as u64, Ordering::Relaxed);
            Ok(written)
        })?;
        
        easy.perform()?;
        
        chunk.downloaded += downloaded.load(Ordering::Relaxed);
        chunk.completed = !cancel_flag.load(Ordering::Relaxed);
        
        Ok(())
    }

    pub fn download_single(
        url: &str,
        file: Arc<Mutex<File>>,
        cancel_flag: &Arc<AtomicBool>,
        progress_tx: &mpsc::Sender<u64>,
    ) -> Result<()> {
        let mut easy = Easy::new();
        easy.url(url)?;
        easy.follow_location(true)?;
        easy.connect_timeout(CONNECT_TIMEOUT)?;
        easy.tcp_keepalive(true)?;
        easy.buffer_size(1024 * 1024)?;
        
        let mut headers = List::new();
        headers.append("User-Agent: Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36")?;
        headers.append("Accept-Encoding: identity")?;
        headers.append("Connection: keep-alive")?;
        easy.http_headers(headers)?;
        
        let cancel = cancel_flag.clone();
        let progress = progress_tx.clone();
        
        easy.write_function(move |data| {
            if cancel.load(Ordering::Relaxed) {
                return Ok(0);
            }
            let mut f = file.lock();
            let written = f.write(data).unwrap_or(0);
            let _ = progress.blocking_send(written as u64);
            Ok(written)
        })?;
        
        easy.perform()?;
        
        Ok(())
    }
}

fn urlencoding_decode(s: &str) -> String {
    let mut result = String::new();
    let mut chars = s.chars().peekable();
    
    while let Some(c) = chars.next() {
        if c == '%' {
            let hex: String = chars.by_ref().take(2).collect();
            if let Ok(byte) = u8::from_str_radix(&hex, 16) {
                result.push(byte as char);
            }
        } else if c == '+' {
            result.push(' ');
        } else {
            result.push(c);
        }
    }
    
    result
}

pub struct ActiveDownload {
    pub info: Arc<RwLock<DownloadTaskInfo>>,
    pub cancel_flag: Arc<AtomicBool>,
    pub max_threads: usize,
}

impl ActiveDownload {
    pub fn new(info: DownloadTaskInfo) -> Self {
        Self {
            info: Arc::new(RwLock::new(info)),
            cancel_flag: Arc::new(AtomicBool::new(false)),
            max_threads: 0,
        }
    }

    pub fn set_max_threads(&mut self, max_threads: usize) {
        self.max_threads = max_threads;
    }

    pub async fn start(&self, progress_tx: mpsc::Sender<DownloadProgress>) -> Result<()> {
        {
            let mut info = self.info.write().await;
            info.status = DownloadStatus::Downloading;
            info.error = None;
        }
        self.cancel_flag.store(false, Ordering::SeqCst);

        let (url, supports_range, total_size, temp_path, final_path) = {
            let info = self.info.read().await;
            (
                info.url.clone(),
                info.supports_range,
                info.total_size,
                info.temp_file_path(),
                info.file_path(),
            )
        };

        let file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&temp_path)?;
        
        if supports_range && total_size > 0 {
            file.set_len(total_size)?;
        }
        let file = Arc::new(Mutex::new(file));

        let (tx, mut rx) = mpsc::channel::<u64>(2000);
        let info_clone = self.info.clone();
        let progress_tx_clone = progress_tx.clone();

        let progress_task = tokio::spawn(async move {
            let mut last_time = Instant::now();
            let mut last_bytes = 0u64;
            let mut speed = 0u64;

            while let Some(bytes) = rx.recv().await {
                let mut info = info_clone.write().await;
                info.downloaded += bytes;

                let now = Instant::now();
                let elapsed = now.duration_since(last_time).as_millis();

                if elapsed >= 100 {
                    let bytes_diff = info.downloaded.saturating_sub(last_bytes);
                    speed = if elapsed > 0 { (bytes_diff * 1000 / elapsed as u64) as u64 } else { 0 };
                    last_time = now;
                    last_bytes = info.downloaded;
                }

                let progress = DownloadProgress {
                    task_id: info.id.clone(),
                    status: info.status,
                    total_size: info.total_size,
                    downloaded: info.downloaded,
                    speed,
                    progress_percent: info.progress(),
                    chunks: info.chunks.clone(),
                    error: None,
                };

                if progress_tx_clone.send(progress).await.is_err() {
                    break;
                }
            }
        });

        let max_threads = self.max_threads;
        let result = if supports_range && total_size > 0 {
            self.download_parallel(&url, file.clone(), &tx, max_threads).await
        } else {
            let cancel = self.cancel_flag.clone();
            let tx_clone = tx.clone();
            let res = tokio::task::spawn_blocking(move || {
                FastDownloadEngine::download_single(&url, file, &cancel, &tx_clone)
            }).await?;
            res
        };

        drop(tx);
        progress_task.await.ok();

        if self.cancel_flag.load(Ordering::Relaxed) {
            let mut info = self.info.write().await;
            info.status = DownloadStatus::Paused;
            return Ok(());
        }

        match result {
            Ok(()) => {
                tokio::fs::rename(&temp_path, &final_path).await?;

                let mut info = self.info.write().await;
                info.status = DownloadStatus::Completed;
                info.downloaded = info.total_size;

                let progress = DownloadProgress {
                    task_id: info.id.clone(),
                    status: DownloadStatus::Completed,
                    total_size: info.total_size,
                    downloaded: info.downloaded,
                    speed: 0,
                    progress_percent: 100.0,
                    chunks: info.chunks.clone(),
                    error: None,
                };
                progress_tx.send(progress).await.ok();
            }
            Err(e) => {
                let mut info = self.info.write().await;
                info.status = DownloadStatus::Failed;
                info.error = Some(e.to_string());

                let progress = DownloadProgress {
                    task_id: info.id.clone(),
                    status: DownloadStatus::Failed,
                    total_size: info.total_size,
                    downloaded: info.downloaded,
                    speed: 0,
                    progress_percent: info.progress(),
                    chunks: info.chunks.clone(),
                    error: info.error.clone(),
                };
                progress_tx.send(progress).await.ok();
            }
        }

        Ok(())
    }

    async fn download_parallel(&self, url: &str, file: Arc<Mutex<File>>, tx: &mpsc::Sender<u64>, max_threads: usize) -> Result<()> {
        let chunks = self.info.read().await.chunks.clone();
        let chunks_arc = Arc::new(Mutex::new(chunks));
        let cancel = self.cancel_flag.clone();
        let url = url.to_string();
        let tx = tx.clone();

        let thread_count = if max_threads > 0 {
            max_threads.min(chunks_arc.lock().len())
        } else {
            chunks_arc.lock().len()
        };

        let mut handles = Vec::new();

        for _ in 0..thread_count {
            let chunks = chunks_arc.clone();
            let cancel = cancel.clone();
            let url = url.clone();
            let tx = tx.clone();
            let file = file.clone();

            let handle = tokio::task::spawn_blocking(move || {
                loop {
                    let chunk_index = {
                        let c = chunks.lock();
                        c.iter().position(|c| !c.completed).unwrap_or(usize::MAX)
                    };

                    if chunk_index == usize::MAX || cancel.load(Ordering::Relaxed) {
                        break;
                    }

                    let mut chunk = {
                        let c = chunks.lock();
                        c[chunk_index].clone()
                    };

                    let chunk_size = chunk.end - chunk.start + 1;
                    if chunk.downloaded >= chunk_size {
                        let mut c = chunks.lock();
                        c[chunk_index].completed = true;
                        continue;
                    }

                    for retry in 0..MAX_RETRIES {
                        if cancel.load(Ordering::Relaxed) {
                            return Ok::<_, anyhow::Error>(());
                        }

                        let result = FastDownloadEngine::download_chunk(
                            &url, &mut chunk, file.clone(), &cancel, &tx
                        );

                        match result {
                            Ok(()) => {
                                let mut c = chunks.lock();
                                c[chunk_index] = chunk.clone();
                                break;
                            }
                            Err(_e) if retry < MAX_RETRIES - 1 => {
                                std::thread::sleep(Duration::from_millis(200 * (retry + 1) as u64));
                            }
                            Err(e) => return Err(e),
                        }
                    }
                }
                Ok(())
            });

            handles.push(handle);
        }

        for handle in handles {
            handle.await??;
        }

        Ok(())
    }

    pub fn pause(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
    }
}
