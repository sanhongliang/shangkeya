// 云端 API 基础封装：BASE_URL / token / fetch / 统一错误
const NS = 'shangkeya';

/** 后端 API 地址：可在桌面端设置页/配置文件覆盖；dev 走本地后端，生产构建走云端服务器 */
export function getBaseUrl(): string {
  const custom = (window as any).__SHANGKEYA_API__;
  if (custom) return custom;
  return import.meta.env.DEV ? 'http://localhost:3000' : 'http://82.156.240.204';
}

export function getToken(): string | null {
  try {
    return localStorage.getItem(`${NS}:token`);
  } catch {
    return null;
  }
}

export function setToken(token: string | null): void {
  try {
    if (token) localStorage.setItem(`${NS}:token`, token);
    else localStorage.removeItem(`${NS}:token`);
  } catch {
    /* ignore */
  }
}

export interface ApiResult<T = unknown> {
  status: number;
  ok: boolean;
  data: T;
  error?: { code: string; message: string };
}

/** 登录信息（用户名/昵称）存储键：与 token 必须同生共死，否则会出现
 *  「界面还是登录状态、实际已经没有 token」的僵尸会话——所有请求都返回登录已过期，
 *  重启软件也不会重新登录（启动逻辑只认 token），表现为怎么登都过期 */
const AUTH_KEY = `${NS}:auth`;

/** 会话失效广播事件：401 时统一清空 token + 登录信息，并通知界面回到登录页 */
export const SESSION_EXPIRED_EVENT = 'sk:session-expired';

export function clearSession(notify = true): void {
  setToken(null);
  try {
    localStorage.removeItem(AUTH_KEY);
  } catch {
    /* ignore */
  }
  if (notify && typeof window !== 'undefined') {
    window.dispatchEvent(new CustomEvent(SESSION_EXPIRED_EVENT));
  }
}

export async function api<T = unknown>(
  path: string,
  opts: { method?: string; body?: unknown; auth?: boolean } = {},
): Promise<ApiResult<T>> {
  const { method = 'GET', body, auth = true } = opts;
  const headers: Record<string, string> = { 'Content-Type': 'application/json' };
  if (auth) {
    const t = getToken();
    if (t) headers.Authorization = 'Bearer ' + t;
  }
  let res: Response;
  try {
    res = await fetch(getBaseUrl() + path, {
      method,
      headers,
      cache: 'no-store',
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch (e) {
    return { status: 0, ok: false, data: null as unknown as T, error: { code: 'NETWORK', message: '无法连接服务器：' + (e instanceof Error ? e.message : String(e)) } };
  }
  let data: unknown = null;
  try {
    data = await res.json();
  } catch {
    /* 非 JSON */
  }
  const bodyObj = (data ?? {}) as { error?: { code?: string; message?: string } };
  if (res.status === 401) {
    // 登录态失效：token 与登录信息一起清掉并通知界面跳登录（只清 token 会留下僵尸会话：
    // 界面看着还登录着，实际上每个请求都「登录已过期」，重启也不会重新登录）
    // 登录接口自己的 401（账号密码错）不能当成会话失效，否则会把刚登录的状态又踢掉
    const code = bodyObj.error?.code;
    if (auth && code !== 'BAD_CREDENTIALS') clearSession(true);
  }
  if (!res.ok) {
    return {
      status: res.status,
      ok: false,
      data: null as unknown as T,
      error: { code: bodyObj.error?.code ?? 'ERROR', message: bodyObj.error?.message ?? `请求失败(${res.status})` },
    };
  }
  return { status: res.status, ok: true, data: data as T };
}
