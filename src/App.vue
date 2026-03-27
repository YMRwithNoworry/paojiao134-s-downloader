<script setup lang="ts">
import { ref, onMounted, onUnmounted } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { open } from '@tauri-apps/plugin-dialog'

interface DownloadTask {
  id: string
  url: string
  file_name: string
  save_path: string
  total_size: number
  downloaded: number
  status: 'Pending' | 'Downloading' | 'Paused' | 'Completed' | 'Failed'
  chunks: ChunkInfo[]
  supports_range: boolean
  created_at: string
  error?: string
}

interface ChunkInfo {
  index: number
  start: number
  end: number
  downloaded: number
  completed: boolean
}

interface DownloadProgress {
  task_id: string
  status: string
  total_size: number
  downloaded: number
  speed: number
  progress_percent: number
  chunks: ChunkInfo[]
  error?: string
}

interface AppSettings {
  default_download_path: string
  auto_start_download: boolean
  max_threads: number
}

const tasks = ref<DownloadTask[]>([])
const newUrl = ref('')
const newFileName = ref('')
const settings = ref<AppSettings>({
  default_download_path: '',
  auto_start_download: true,
  max_threads: 0
})
const progressMap = ref<Map<string, DownloadProgress>>(new Map())
const showSettings = ref(false)

let unlisten: (() => void) | null = null

const formatSize = (bytes: number): string => {
  if (bytes === 0) return '0 B'
  const k = 1024
  const sizes = ['B', 'KB', 'MB', 'GB', 'TB']
  const i = Math.floor(Math.log(bytes) / Math.log(k))
  return parseFloat((bytes / Math.pow(k, i)).toFixed(2)) + ' ' + sizes[i]
}

const formatSpeed = (bytesPerSec: number): string => {
  return formatSize(bytesPerSec) + '/s'
}

const getProgress = (task: DownloadTask): number => {
  const progress = progressMap.value.get(task.id)
  if (progress) return progress.progress_percent
  if (task.total_size === 0) return 0
  return (task.downloaded / task.total_size * 100)
}

const getSpeed = (task: DownloadTask): number => {
  const progress = progressMap.value.get(task.id)
  return progress?.speed ?? 0
}

const getDownloaded = (task: DownloadTask): number => {
  const progress = progressMap.value.get(task.id)
  return progress?.downloaded ?? task.downloaded
}

const statusText = (status: string): string => {
  const map: Record<string, string> = {
    Pending: '等待中',
    Downloading: '下载中',
    Paused: '已暂停',
    Completed: '已完成',
    Failed: '失败'
  }
  return map[status] || status
}

const statusClass = (status: string): string => {
  const map: Record<string, string> = {
    Pending: 'status-pending',
    Downloading: 'status-downloading',
    Paused: 'status-paused',
    Completed: 'status-completed',
    Failed: 'status-failed'
  }
  return map[status] || ''
}

const threadsText = (threads: number): string => {
  return threads === 0 ? '自动（最快）' : `${threads} 线程`
}

async function loadTasks() {
  try {
    tasks.value = await invoke<DownloadTask[]>('get_all_tasks')
  } catch (e) {
    console.error('Failed to load tasks:', e)
  }
}

async function loadSettings() {
  try {
    settings.value = await invoke<AppSettings>('get_settings')
  } catch (e) {
    console.error('Failed to load settings:', e)
  }
}

async function selectDownloadPath() {
  try {
    const selected = await open({
      directory: true,
      multiple: false,
      defaultPath: settings.value.default_download_path
    })
    if (selected && typeof selected === 'string') {
      settings.value.default_download_path = selected
      await invoke('set_default_path', { path: selected })
    }
  } catch (e) {
    console.error('Failed to select path:', e)
  }
}

async function saveSettings() {
  try {
    await invoke('update_settings', { settings: settings.value })
  } catch (e) {
    console.error('Failed to save settings:', e)
  }
}

async function addDownload() {
  if (!newUrl.value.trim()) return
  
  try {
    await invoke<DownloadTask>('create_download_task', {
      url: newUrl.value.trim(),
      fileName: newFileName.value.trim() || null,
      savePath: null
    })
    newUrl.value = ''
    newFileName.value = ''
    await loadTasks()
  } catch (e) {
    console.error('Failed to create task:', e)
    alert('创建下载任务失败: ' + e)
  }
}

async function startDownload(taskId: string) {
  try {
    await invoke('start_download', { taskId })
    await loadTasks()
  } catch (e) {
    console.error('Failed to start download:', e)
    alert('启动下载失败: ' + e)
  }
}

async function pauseDownload(taskId: string) {
  try {
    await invoke('pause_download', { taskId })
    await loadTasks()
  } catch (e) {
    console.error('Failed to pause download:', e)
  }
}

async function resumeDownload(taskId: string) {
  try {
    await invoke('resume_download', { taskId })
    await loadTasks()
  } catch (e) {
    console.error('Failed to resume download:', e)
  }
}

async function cancelDownload(taskId: string) {
  try {
    await invoke('cancel_download', { taskId })
    await loadTasks()
  } catch (e) {
    console.error('Failed to cancel download:', e)
  }
}

onMounted(async () => {
  await loadTasks()
  await loadSettings()
  
  unlisten = await listen<DownloadProgress>('download-progress', (event) => {
    progressMap.value.set(event.payload.task_id, event.payload)
    
    const idx = tasks.value.findIndex(t => t.id === event.payload.task_id)
    if (idx !== -1) {
      tasks.value[idx].status = event.payload.status as DownloadTask['status']
      tasks.value[idx].downloaded = event.payload.downloaded
      tasks.value[idx].total_size = event.payload.total_size
    }
  })
})

onUnmounted(() => {
  if (unlisten) unlisten()
})
</script>

<template>
  <div class="app">
    <header class="header">
      <div class="header-content">
        <h1>Turbo Downloader</h1>
        <button @click="showSettings = !showSettings" class="btn-icon" :class="{ active: showSettings }">
          <svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
            <circle cx="12" cy="12" r="3"></circle>
            <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 0 1 0 2.83 2 2 0 0 1-2.83 0l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-2 2 2 2 0 0 1-2-2v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 0 1-2.83 0 2 2 0 0 1 0-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1-2-2 2 2 0 0 1 2-2h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 0 1 0-2.83 2 2 0 0 1 2.83 0l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 2-2 2 2 0 0 1 2 2v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 0 1 2.83 0 2 2 0 0 1 0 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 2 2 2 2 0 0 1-2 2h-.09a1.65 1.65 0 0 0-1.51 1z"></path>
          </svg>
        </button>
      </div>
      <p class="subtitle">极速下载管理器</p>
    </header>

    <div v-if="showSettings" class="settings-panel">
      <h3>设置</h3>
      
      <div class="setting-item">
        <label>默认保存位置</label>
        <div class="path-selector">
          <input type="text" v-model="settings.default_download_path" readonly />
          <button @click="selectDownloadPath" class="btn btn-small">选择</button>
        </div>
      </div>

      <div class="setting-item">
        <label>
          <input type="checkbox" v-model="settings.auto_start_download" @change="saveSettings" />
          添加任务后自动开始下载
        </label>
      </div>

      <div class="setting-item">
        <label>下载线程数</label>
        <div class="thread-options">
          <button 
            v-for="option in [0, 4, 8, 16, 32, 64]" 
            :key="option"
            @click="settings.max_threads = option; saveSettings()"
            class="btn btn-small"
            :class="{ active: settings.max_threads === option }"
          >
            {{ threadsText(option) }}
          </button>
        </div>
        <p class="hint">自动模式会根据文件大小智能选择最优线程数</p>
      </div>
    </div>

    <div class="add-section">
      <div class="input-row">
        <input
          v-model="newUrl"
          type="text"
          placeholder="输入下载链接..."
          class="url-input"
          @keyup.enter="addDownload"
        />
        <input
          v-model="newFileName"
          type="text"
          placeholder="文件名（可选）"
          class="filename-input"
        />
        <button @click="addDownload" class="btn btn-primary">
          添加下载
        </button>
      </div>
    </div>

    <div class="tasks-section">
      <div v-if="tasks.length === 0" class="empty-state">
        <p>暂无下载任务</p>
        <p class="hint">添加链接开始极速下载</p>
      </div>

      <div v-else class="task-list">
        <div
          v-for="task in tasks"
          :key="task.id"
          class="task-item"
          :class="statusClass(task.status)"
        >
          <div class="task-header">
            <span class="task-name">{{ task.file_name }}</span>
            <span class="task-status" :class="statusClass(task.status)">
              {{ statusText(task.status) }}
            </span>
          </div>

          <div class="task-url">{{ task.url }}</div>

          <div class="progress-bar">
            <div
              class="progress-fill"
              :style="{ width: getProgress(task) + '%' }"
            ></div>
          </div>

          <div class="task-info">
            <span>{{ formatSize(getDownloaded(task)) }} / {{ formatSize(task.total_size) }}</span>
            <span v-if="task.status === 'Downloading'">{{ formatSpeed(getSpeed(task)) }}</span>
            <span>{{ getProgress(task).toFixed(1) }}%</span>
          </div>

          <div class="task-actions">
            <button
              v-if="task.status === 'Pending'"
              @click="startDownload(task.id)"
              class="btn btn-small"
            >
              开始
            </button>
            <button
              v-if="task.status === 'Downloading'"
              @click="pauseDownload(task.id)"
              class="btn btn-small btn-warning"
            >
              暂停
            </button>
            <button
              v-if="task.status === 'Paused'"
              @click="resumeDownload(task.id)"
              class="btn btn-small"
            >
              继续
            </button>
            <button
              v-if="task.status !== 'Downloading' && task.status !== 'Completed'"
              @click="cancelDownload(task.id)"
              class="btn btn-small btn-danger"
            >
              删除
            </button>
          </div>

          <div v-if="task.error" class="task-error">
            {{ task.error }}
          </div>
        </div>
      </div>
    </div>
  </div>
</template>

<style>
* {
  margin: 0;
  padding: 0;
  box-sizing: border-box;
}

body {
  font-family: -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, Oxygen, Ubuntu, sans-serif;
  background: linear-gradient(135deg, #1a1a2e 0%, #16213e 100%);
  min-height: 100vh;
  color: #e0e0e0;
}

.app {
  max-width: 900px;
  margin: 0 auto;
  padding: 20px;
}

.header {
  text-align: center;
  margin-bottom: 20px;
  padding: 20px 0;
}

.header-content {
  display: flex;
  justify-content: center;
  align-items: center;
  gap: 15px;
}

.header h1 {
  font-size: 2rem;
  font-weight: 700;
  background: linear-gradient(90deg, #00d4ff, #7b2cbf);
  -webkit-background-clip: text;
  -webkit-text-fill-color: transparent;
  background-clip: text;
}

.btn-icon {
  background: rgba(255, 255, 255, 0.1);
  border: none;
  border-radius: 8px;
  padding: 8px;
  cursor: pointer;
  color: #888;
  transition: all 0.2s;
}

.btn-icon:hover, .btn-icon.active {
  background: rgba(255, 255, 255, 0.2);
  color: #00d4ff;
}

.subtitle {
  color: #888;
  margin-top: 5px;
}

.settings-panel {
  background: rgba(255, 255, 255, 0.05);
  border-radius: 12px;
  padding: 20px;
  margin-bottom: 20px;
  border: 1px solid rgba(255, 255, 255, 0.1);
}

.settings-panel h3 {
  margin-bottom: 15px;
  color: #00d4ff;
}

.setting-item {
  margin-bottom: 15px;
}

.setting-item label {
  display: flex;
  align-items: center;
  gap: 8px;
  color: #ccc;
  cursor: pointer;
}

.setting-item input[type="checkbox"] {
  width: 18px;
  height: 18px;
  cursor: pointer;
}

.path-selector {
  display: flex;
  gap: 10px;
  margin-top: 8px;
}

.path-selector input {
  flex: 1;
  padding: 10px;
  border: 1px solid rgba(255, 255, 255, 0.2);
  border-radius: 8px;
  background: rgba(0, 0, 0, 0.3);
  color: #fff;
}

.thread-options {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  margin-top: 8px;
}

.thread-options .btn.active {
  background: linear-gradient(90deg, #00d4ff, #7b2cbf);
  color: #fff;
}

.hint {
  font-size: 12px;
  color: #666;
  margin-top: 5px;
}

.add-section {
  background: rgba(255, 255, 255, 0.05);
  border-radius: 12px;
  padding: 20px;
  margin-bottom: 20px;
  border: 1px solid rgba(255, 255, 255, 0.1);
}

.input-row {
  display: flex;
  gap: 10px;
}

.url-input {
  flex: 1;
  padding: 12px 16px;
  border: 1px solid rgba(255, 255, 255, 0.2);
  border-radius: 8px;
  background: rgba(0, 0, 0, 0.3);
  color: #fff;
  font-size: 14px;
}

.filename-input {
  width: 200px;
  padding: 12px 16px;
  border: 1px solid rgba(255, 255, 255, 0.2);
  border-radius: 8px;
  background: rgba(0, 0, 0, 0.3);
  color: #fff;
  font-size: 14px;
}

.url-input::placeholder,
.filename-input::placeholder {
  color: #666;
}

.btn {
  padding: 12px 24px;
  border: none;
  border-radius: 8px;
  cursor: pointer;
  font-size: 14px;
  font-weight: 600;
  transition: all 0.2s;
}

.btn-primary {
  background: linear-gradient(90deg, #00d4ff, #7b2cbf);
  color: #fff;
}

.btn-primary:hover {
  transform: translateY(-1px);
  box-shadow: 0 4px 15px rgba(0, 212, 255, 0.3);
}

.btn-small {
  padding: 6px 14px;
  font-size: 12px;
  background: rgba(255, 255, 255, 0.1);
  color: #fff;
}

.btn-small:hover {
  background: rgba(255, 255, 255, 0.2);
}

.btn-warning {
  background: rgba(255, 193, 7, 0.2);
  color: #ffc107;
}

.btn-danger {
  background: rgba(244, 67, 54, 0.2);
  color: #f44336;
}

.tasks-section {
  background: rgba(255, 255, 255, 0.05);
  border-radius: 12px;
  padding: 20px;
  border: 1px solid rgba(255, 255, 255, 0.1);
}

.empty-state {
  text-align: center;
  padding: 60px 20px;
  color: #666;
}

.empty-state .hint {
  font-size: 12px;
  margin-top: 10px;
}

.task-list {
  display: flex;
  flex-direction: column;
  gap: 15px;
}

.task-item {
  background: rgba(0, 0, 0, 0.3);
  border-radius: 10px;
  padding: 16px;
  border: 1px solid rgba(255, 255, 255, 0.1);
  transition: all 0.2s;
}

.task-item:hover {
  border-color: rgba(255, 255, 255, 0.2);
}

.task-item.status-downloading {
  border-color: rgba(0, 212, 255, 0.3);
}

.task-item.status-completed {
  border-color: rgba(76, 175, 80, 0.3);
}

.task-item.status-failed {
  border-color: rgba(244, 67, 54, 0.3);
}

.task-header {
  display: flex;
  justify-content: space-between;
  align-items: center;
  margin-bottom: 8px;
}

.task-name {
  font-weight: 600;
  color: #fff;
  max-width: 70%;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.task-status {
  font-size: 12px;
  padding: 4px 10px;
  border-radius: 20px;
  background: rgba(255, 255, 255, 0.1);
}

.task-status.status-downloading {
  background: rgba(0, 212, 255, 0.2);
  color: #00d4ff;
}

.task-status.status-paused {
  background: rgba(255, 193, 7, 0.2);
  color: #ffc107;
}

.task-status.status-completed {
  background: rgba(76, 175, 80, 0.2);
  color: #4caf50;
}

.task-status.status-failed {
  background: rgba(244, 67, 54, 0.2);
  color: #f44336;
}

.task-url {
  font-size: 12px;
  color: #666;
  margin-bottom: 12px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.progress-bar {
  height: 6px;
  background: rgba(255, 255, 255, 0.1);
  border-radius: 3px;
  overflow: hidden;
  margin-bottom: 10px;
}

.progress-fill {
  height: 100%;
  background: linear-gradient(90deg, #00d4ff, #7b2cbf);
  border-radius: 3px;
  transition: width 0.3s ease;
}

.task-info {
  display: flex;
  justify-content: space-between;
  font-size: 12px;
  color: #888;
  margin-bottom: 10px;
}

.task-actions {
  display: flex;
  gap: 8px;
}

.task-error {
  margin-top: 10px;
  padding: 8px 12px;
  background: rgba(244, 67, 54, 0.1);
  border-radius: 6px;
  font-size: 12px;
  color: #f44336;
}
</style>
