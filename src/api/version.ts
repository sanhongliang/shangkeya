import { APP_VERSION } from '@/app-version';

/** 版本信息地址：服务器下载目录下的一份静态 json（发版脚本会随安装包一起更新） */
const VERSION_JSON = 'http://82.156.240.204/download/version.json';

export interface UpdateInfo {
  version: string;
  url: string;
  size?: number;
  notes?: string;
}

const isTauri = () => typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

/** 版本号比较：a>b 返回 1，相等 0，a<b 返回 -1（按数字段比较，忽略前导 v） */
function cmpVersion(a: string, b: string): number {
  const norm = (v: string) =>
    v
      .trim()
      .replace(/^v/i, '')
      .split('.')
      .map((s) => parseInt(s.replace(/[^0-9]/g, ''), 10) || 0);
  const x = norm(a);
  const y = norm(b);
  const len = Math.max(x.length, y.length);
  for (let i = 0; i < len; i += 1) {
    const d = (x[i] ?? 0) - (y[i] ?? 0);
    if (d !== 0) return d > 0 ? 1 : -1;
  }
  return 0;
}

/** 当前版本：桌面端读程序版本，网页端用打包时写入的常量 */
export async function getCurrentVersion(): Promise<string> {
  if (isTauri()) {
    try {
      const { getVersion } = await import('@tauri-apps/api/app');
      const v = await getVersion();
      if (v) return v;
    } catch {
      /* 取不到就退回常量 */
    }
  }
  return APP_VERSION;
}

/** 检查更新：有新版本返回信息，否则 null（网络异常一律当成"没有更新"，不打扰使用） */
export async function checkUpdate(): Promise<UpdateInfo | null> {
  let text = '';
  try {
    if (isTauri()) {
      const { invoke } = await import('@tauri-apps/api/core');
      // 走系统 curl：webview 直接 fetch 会被跨域限制拦住
      text = await invoke<string>('fetch_url_text', { url: VERSION_JSON });
    } else {
      const r = await fetch('/download/version.json', { cache: 'no-store' });
      if (!r.ok) return null;
      text = await r.text();
    }
  } catch {
    return null;
  }
  try {
    const j = JSON.parse(text) as {
      version?: string;
      notes?: string;
      windows?: { version?: string; url?: string; size?: number; notes?: string };
    };
    const win = j.windows ?? {};
    const latest = String(win.version ?? j.version ?? '').trim();
    const url = String(win.url ?? '').trim();
    if (!latest || !url) return null;
    const current = await getCurrentVersion();
    if (cmpVersion(latest, current) <= 0) return null;
    return {
      version: latest,
      url,
      size: typeof win.size === 'number' ? win.size : undefined,
      notes: win.notes ?? j.notes,
    };
  } catch {
    return null;
  }
}

/** 下载并启动安装程序：桌面端下到临时目录后直接拉起安装；网页端打开下载页 */
export async function downloadUpdate(info: UpdateInfo): Promise<string> {
  if (isTauri()) {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke<string>('download_and_install', { url: info.url, version: info.version });
  }
  window.open('/download/', '_blank');
  return '';
}
