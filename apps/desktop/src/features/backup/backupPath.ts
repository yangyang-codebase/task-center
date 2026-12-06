import { documentDir, homeDir } from '@tauri-apps/api/path';

/** The directory of the last successful backup, remembered for the next default. */
const SAVED_DIRECTORY_KEY = 'task-center.backup-directory';

export type DefaultBackupPath = {
  path: string;
  /** A user-facing reason instead of a path when neither directory can be resolved. */
  warning: string;
};

function pad(value: number): string {
  return String(value).padStart(2, '0');
}

/** Local `YYYYMMDD-HHmm`, the stamp used by the default file name. */
export function backupFileName(date = new Date()): string {
  const day = `${date.getFullYear()}${pad(date.getMonth() + 1)}${pad(date.getDate())}`;
  const time = `${pad(date.getHours())}${pad(date.getMinutes())}`;
  return `任务中心备份-${day}-${time}.sqlite3`;
}

function joinDirectory(directory: string, name: string): string {
  return /[\\/]$/.test(directory) ? `${directory}${name}` : `${directory}\\${name}`;
}

function directoryOf(path: string): string {
  const index = Math.max(path.lastIndexOf('\\'), path.lastIndexOf('/'));
  return index <= 2 ? '' : path.slice(0, index);
}

function savedDirectory(): string {
  try {
    const value = window.localStorage.getItem(SAVED_DIRECTORY_KEY)?.trim() ?? '';
    return /^(?:[A-Za-z]:[\\/]|\\\\[^\\/]+[\\/][^\\/]+)/.test(value) ? value : '';
  } catch {
    return '';
  }
}

/**
 * Remembers the folder a backup was written to. It is only a convenience for the
 * next suggested name; a storage failure never affects the backup that succeeded.
 */
export function rememberBackupDirectory(path: string): void {
  const directory = directoryOf(path);
  if (!directory) return;
  try {
    window.localStorage.setItem(SAVED_DIRECTORY_KEY, directory);
  } catch {
    // The backup is complete; only the next default path is affected.
  }
}

/**
 * A fresh timestamped name in the folder the last backup used. It keeps the next
 * click from reusing the exact file that was just written, and it preserves the
 * folder chosen in the editable path box.
 */
export function nextBackupPath(previousPath: string, date = new Date()): string {
  const directory = directoryOf(previousPath);
  return directory ? joinDirectory(directory, backupFileName(date)) : '';
}

function unavailableReason(reason: unknown): string {
  const text = reason instanceof Error ? reason.message : String(reason ?? '');
  if (/not allowed by ACL/i.test(text)) return '当前构建未开放系统目录访问权限';
  return text || '无法读取系统目录';
}

/**
 * Default backup path: documents directory from Tauri's path API, then a folder
 * remembered from the previous successful backup. This build has no ACL capability
 * for `core:path`, so the first run can only explain why the box is empty; a path
 * typed by the user is never overwritten and is remembered after the first backup.
 */
export async function defaultBackupPath(date = new Date()): Promise<DefaultBackupPath> {
  const name = backupFileName(date);
  let reason = '';
  try {
    const directory = await documentDir();
    if (directory) return { path: joinDirectory(directory, name), warning: '' };
    reason = '系统未返回文档目录';
  } catch (error) {
    reason = unavailableReason(error);
  }
  try {
    const home = await homeDir();
    if (home) return { path: joinDirectory(`${home}\\Documents`, name), warning: '' };
  } catch {
    // Keep the reason from the first attempt.
  }
  const remembered = savedDirectory();
  if (remembered) return { path: joinDirectory(remembered, name), warning: '' };
  return { path: '', warning: `${reason}；请填写绝对路径，成功备份后会记住所在目录。` };
}
