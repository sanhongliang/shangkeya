// 桌面端云端数据服务：登录 / 加载云端状态 / 整包同步（含课次与手机端合并）
import { api, setToken } from './client';
import type { IAppData, ICourse, IStudent } from '@/data/types';

export interface CloudUser {
  id: number;
  username: string;
  name: string;
  role: string;
  org_id: number;
  expires_at?: string | null; // 账号到期时间（老师账号）
}

/** 云端登录 */
export async function cloudLogin(username: string, password: string): Promise<{ ok: boolean; user?: CloudUser; message?: string }> {
  const r = await api<{ token: string; user: CloudUser }>('/api/auth/login', {
    method: 'POST',
    body: { username, password },
    auth: false,
  });
  if (r.ok && r.data.token) {
    setToken(r.data.token);
    return { ok: true, user: r.data.user };
  }
  return { ok: false, message: r.error?.message ?? '登录失败' };
}

/** 获取注册图形验证码（SVG dataURL + captcha_id） */
export async function fetchCaptcha(): Promise<{ captcha_id: string; img: string } | null> {
  const r = await api<{ captcha_id: string; img: string }>('/api/auth/captcha', { auth: false });
  return r.ok ? r.data : null;
}

/** 云端注册（需图形验证码）；成功后自动写入 token */
export async function cloudRegister(
  username: string,
  password: string,
  captchaId: string,
  captcha: string,
): Promise<{ ok: boolean; message?: string }> {
  const r = await api<{ token: string; user: CloudUser }>('/api/auth/register', {
    method: 'POST',
    body: { username, password, captcha_id: captchaId, captcha },
    auth: false,
  });
  if (r.ok && r.data.token) {
    setToken(r.data.token);
    return { ok: true };
  }
  return { ok: false, message: r.error?.message ?? '注册失败' };
}

/** 充值卡兑换续期：已登录给当前账号；未登录可传账号密码自救（成功返回 token 自动登录） */
export async function redeemCard(
  code: string,
  creds?: { username?: string; password?: string },
): Promise<{
  ok: boolean;
  message?: string;
  days?: number;
  type?: string;
  expires_at?: string;
  token?: string;
}> {
  const r = await api<{ ok: boolean; days: number; type: string; expires_at: string; token?: string }>(
    '/api/cards/redeem',
    {
      method: 'POST',
      body: { code, ...(creds?.username ? { username: creds.username, password: creds.password } : {}) },
    },
  );
  if (r.ok) {
    const out: { ok: true; days: number; type: string; expires_at: string; token?: string } = {
      ok: true,
      days: Number(r.data.days),
      type: r.data.type,
      expires_at: r.data.expires_at,
    };
    if (r.data.token) out.token = r.data.token;
    return out;
  }
  return { ok: false, message: r.error?.message ?? '兑换失败' };
}

/** 当前账号信息（含到期时间） */
export async function fetchMyAccount(): Promise<{ ok: boolean; expires_at?: string | null; message?: string }> {
  const r = await api<{ user: { expires_at?: string | null } }>('/api/auth/me');
  if (r.ok) return { ok: true, expires_at: r.data.user.expires_at ?? null };
  return { ok: false, message: r.error?.message ?? '获取账号信息失败' };
}

/** 静默续期：用当前 token 换一个新 token。软件开着不关时定期调用，登录态就不会 12 小时到期突然掉线 */
export async function refreshToken(): Promise<boolean> {
  const r = await api<{ token: string }>('/api/auth/refresh', { method: 'POST', body: {} });
  if (r.ok && r.data?.token) {
    setToken(r.data.token);
    return true;
  }
  return false;
}

/** 拉取云端业务状态（组装 IAppData 业务块；courseware 由本地提供） */
export async function loadCloudState(): Promise<Partial<IAppData>> {
  const r = await api<Partial<IAppData>>('/api/desktop/state');
  if (!r.ok) {
    const e = new Error(r.error?.message ?? '加载云端数据失败') as Error & { status?: number };
    e.status = r.status; // 401 是登录态失效，网络错误/500 不能当成掉线（否则一断网就被踢回登录页）
    throw e;
  }
  return r.data;
}

// 最近一次已成功同步到服务器的业务快照（module 级共享）：
// 页面里“保存后立即同步”（如保存课堂总结）成功后标记该快照，
// AppProvider 的 800ms 防抖推送读到同一快照时会跳过，避免同一份数据被重复推送、
// 以及 syncCloudState 内部重复拉取云端 state（含学生列表数据）。
let lastSyncedSnap = '';
export function getLastSyncedSnap(): string { return lastSyncedSnap; }
export function markLastSyncedSnap(snap: string): void { lastSyncedSnap = snap; }
/** 业务数据快照串（判断数据是否有变化；与 syncCloudState 上传的字段一致） */
export function snapOfBusiness(payload: IAppData): string {
  return JSON.stringify({
    students: payload.students,
    archivedStudents: payload.archivedStudents,
    courses: payload.courses,
    schedule: payload.schedule,
    recharges: payload.recharges,
    scores: payload.scores,
    settings: payload.settings,
    announcement: payload.announcement,
  });
}

/** 课次合并：本地 courses 与云端课次（手机端/另一个窗口可能改动）合并
 *  - 云端有、本地无 → 并入本地（手机端新建的课次保留）
 *  - 本地有、云端无 → 保留本地（随 sync 上传）
 *  - 都有 → 按课次修改时间戳 _t 取较新的一方（同值/都没有时本地优先），
 *    并把另一方已有的「课件目录 / 上课内容 / 总结」补进来，避免一边没同步到就抹掉另一边
 */
export function mergeCourses(local: ICourse[], remote: ICourse[]): ICourse[] {
  const key = (c: ICourse) => `${c.studentId}|${c.date}|${c.start}`;
  // 同一节课的身份优先按课程 id（_fid）：课程被改过学员/日期/时间后 key 会变，
  // 若只按 key 合并，云端那条旧行会被当成「手机端新建的课次」塞回本地，
  // 再随 sync 传回服务器 → 改完原课程又出现。缺 id 的老数据才退回 key。
  const ident = (c: ICourse) => (c.id ? `id:${c.id}` : `k:${key(c)}`);
  const localKeys = new Set(local.map(key));
  const localIdents = new Set(local.map(ident));
  const remoteByIdent = new Map(remote.map((c) => [ident(c), c]));
  const merged = local.map((lc) => {
    const rc = remoteByIdent.get(ident(lc));
    if (!rc) return lc;
    const lt = lc._t ?? 0;
    const rt = rc._t ?? 0;
    // 课次整体（完成状态 / 内容 / 备注 / 课件目录）按修改时间戳取新；
    // 都没有时间戳（老数据）时仍以本地为准，但完成状态取「任一方已完成」，
    // 避免本地还没同步到服务器的完成标记被显示成「待上课」
    const newer = rt > lt ? rc : lc;
    const older = rt > lt ? lc : rc;
    const out: ICourse = { ...newer };
    if (rt === lt && (lc.done || rc.done)) out.done = true;
    // 课件目录：取较新一方；较新一方为空而另一方有记录时保留已有的，防"空目录覆盖"
    if ((out.files?.length ?? 0) === 0 && (older.files?.length ?? 0) > 0) {
      out.files = older.files;
    }
    // 上课内容 / 备注：较新一方为空时用另一方补齐（老数据里这些字段常只在一边有）
    if (!String(out.content ?? '').trim() && String(older.content ?? '').trim()) {
      out.content = older.content;
    }
    if (!String(out.remark ?? '').trim() && String(older.remark ?? '').trim()) {
      out.remark = older.remark;
    }
    // 总结：按 _t 较新优先；同值或都没有时以云端为准（服务器是权威，
    // 避免本地"打开弹窗时的默认值"覆盖手机端已保存的真实总结）
    const ls = out.summary;
    const os = older === lc ? rc.summary : lc.summary;
    if (!ls && os) out.summary = os;
    else if (ls && os) {
      const lst = ls._t ?? 0;
      const ost = os._t ?? 0;
      if (ost > lst || (ost === lst && older !== lc)) out.summary = { ...os, _t: ls._t };
    }
    return out;
  });
  for (const rc of remote) {
    if (localIdents.has(ident(rc))) continue; // 同一节课：已由本地版本取代，不复活云端旧行
    if (localKeys.has(key(rc))) continue; // 本地已有同一时段同一学员的课，避免重复
    merged.push(rc); // 手机端新建的课次
  }
  // 排序：按日期+时间
  merged.sort((a, b) => (a.date + a.start).localeCompare(b.date + b.start));
  return merged;
}

/** 整包同步到云端（courses 块先与云端合并，避免覆盖手机端课次改动） */
export async function syncCloudState(data: IAppData): Promise<void> {
  // 先拉云端课次（手机端可能编辑过）
  const remote = await loadCloudState();
  const remoteCourses = remote.courses ?? [];
  const mergedCourses = mergeCourses(data.courses ?? [], remoteCourses);

  const body = {
    students: data.students ?? [],
    archivedStudents: data.archivedStudents ?? [],
    courses: mergedCourses,
    schedule: data.schedule ?? [],
    recharges: data.recharges ?? [],
    scores: data.scores ?? {},
    settings: data.settings ?? {},
    announcement: data.announcement ?? { title: '', content: '', expireAt: '' },
  };
  const r = await api('/api/desktop/sync', { method: 'PUT', body });
  if (!r.ok) throw new Error(r.error?.message ?? '保存到服务器失败');
}

/** 单条课次完成状态（确认完成 / 取消完成）——立即写服务器，不等 800ms 整包同步 */
export async function setCourseDone(fid: string, done: boolean): Promise<{ ok: boolean; message?: string }> {
  const r = await api('/api/desktop/course-done', { method: 'POST', body: { fid, done } });
  if (!r.ok) {
    console.error('[cloud] 更新完成状态失败：', r.error?.message);
    return { ok: false, message: r.error?.message };
  }
  return { ok: true };
}

/** 单条修改课次（学员 / 日期 / 开始时间 / 时长）——立即写服务器。
 *  整包 sync 对“已确认完成”的课只保留原行、不重插，所以已完成课必须走这条单条接口才改得动；
 *  未完成课也用它，避免整包 sync 把云端旧行合并回来后“原课程又出现”。 */
export async function updateCourse(
  course: ICourse,
): Promise<{ ok: boolean; message?: string }> {
  const r = await api('/api/desktop/course-update', { method: 'POST', body: { course } });
  if (!r.ok) {
    console.error('[cloud] 修改课程失败：', r.error?.message);
    return { ok: false, message: r.error?.message };
  }
  return { ok: true };
}

/** 单条保存学员（新增/更新）——服务器按 fid 逐条 upsert，不覆盖服务器其他学员（增删改查针对服务器） */
export async function saveStudent(student: IStudent): Promise<boolean> {
  const r = await api('/api/desktop/students', { method: 'POST', body: { student } });
  if (!r.ok) { console.error('[cloud] 保存学员失败：', r.error?.message); return false; }
  return true;
}

/** 学员移入历史（服务器行保留，active=false） */
export async function archiveStudent(fid: string): Promise<boolean> {
  const r = await api('/api/desktop/student-archive', { method: 'POST', body: { fid } });
  if (!r.ok) { console.error('[cloud] 移入历史失败：', r.error?.message); return false; }
  return true;
}

/** 彻底删除学员（仅本账号名下） */
export async function deleteStudent(fid: string): Promise<boolean> {
  const r = await api('/api/desktop/student-delete', { method: 'POST', body: { fid } });
  if (!r.ok) { console.error('[cloud] 删除学员失败：', r.error?.message); return false; }
  return true;
}
