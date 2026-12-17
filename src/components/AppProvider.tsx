import { useCallback, useEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { AppDataContext } from '@/data/app-store';
import type { IAppDataApi, IAuthUser } from '@/data/app-store';
import type { IAppData, ICourse, ICourseNode, IStudent } from '@/data/types';
import { buildSeed } from '@/data/seed';
import { cloudLogin, loadCloudState, syncCloudState, getLastSyncedSnap, markLastSyncedSnap, snapOfBusiness, mergeCourses, refreshToken } from '@/api/desktop';
import { backupBusinessData } from '@/api/backup';
import { getToken, setToken, SESSION_EXPIRED_EVENT } from '@/api/client';
import { toast } from 'sonner';

const NS = 'shangkeya';
// 课件目录树本地持久化键：文件本体已存 IndexedDB，目录树仅内存 → 不持久化会导致添加的课件重启后丢失
const CW_STORAGE_KEY = `${NS}:courseware`;
// 学员数据本地持久化键：重启后先恢复本地再与云端合并，防止「添加后未同步/登录时云端覆盖」导致新增学员消失
const STUDENTS_KEY = `${NS}:students`;
const ARCHIVED_KEY = `${NS}:archivedStudents`;
const DELETED_FIDS_KEY = `${NS}:deletedStudentFids`; // 本地删除墓碑（防云端未同步时合并复活）

function emptySeed(): IAppData {
  const seed = buildSeed();
  try {
    const raw = localStorage.getItem(CW_STORAGE_KEY);
    if (raw) {
      const parsed = JSON.parse(raw) as Record<string, ICourseNode[]>;
      if (parsed && typeof parsed === 'object') seed.courseware = parsed;
    }
    const stuRaw = localStorage.getItem(STUDENTS_KEY);
    if (stuRaw) {
      const parsed = JSON.parse(stuRaw) as IStudent[];
      if (Array.isArray(parsed)) seed.students = parsed;
    }
    const arcRaw = localStorage.getItem(ARCHIVED_KEY);
    if (arcRaw) {
      const parsed = JSON.parse(arcRaw) as IStudent[];
      if (Array.isArray(parsed)) seed.archivedStudents = parsed;
    }
  } catch {
    /* 读取失败忽略（使用空数据） */
  }
  return seed;
}

/** 合并云端与本地学员：本地优先（最新编辑/未同步新增），云端补缺（学校新增/其他设备），墓碑排除（本地删除不复活） */
function mergeStudents(cloud: IStudent[] | undefined, local: IStudent[], tombstones: Set<string>): IStudent[] {
  const out: IStudent[] = [];
  const seen = new Set<string>();
  for (const s of local ?? []) {
    if (!s?.id || tombstones.has(s.id)) continue;
    out.push(s);
    seen.add(s.id);
  }
  for (const s of cloud ?? []) {
    if (!s?.id || tombstones.has(s.id) || seen.has(s.id)) continue;
    out.push(s);
    seen.add(s.id);
  }
  return out;
}

/** 老版本把「本节课用过哪些课件」只记在本地 localStorage（本机目录加入的节点、本次添加课件 id、
 *  前节内容加入本课的 id），而服务器 /state 又不返回 course.files，导致历史课程记录、课堂「前节内容」、
 *  学员管理页「上课内容」永远看不到课件。这里在本机把这些本地记录补进对应课程的 files：
 *  云端已有记录（files 非空）的课程不动，只补空的那部分，补完随整包同步写回服务器。 */
function backfillCourseFiles(
  courses: ICourse[],
  courseware: Record<string, ICourseNode[]>,
): { courses: ICourse[]; changed: boolean } {
  let changed = false;
  const byId = new Map<string, ICourseNode>();
  const walk = (nodes: ICourseNode[]) => {
    for (const n of nodes ?? []) {
      if (n?.id) byId.set(n.id, n);
      if (n?.children?.length) walk(n.children);
    }
  };
  for (const group of Object.values(courseware ?? {})) walk(group ?? []);
  const out = courses.map((c) => {
    if (c.files && c.files.length > 0) return c;
    if (typeof localStorage === 'undefined') return c;
    const found: ICourseNode[] = [];
    try {
      const nodes = JSON.parse(
        localStorage.getItem(`skey_local_lesson_nodes_${c.id}`) ?? '[]',
      ) as ICourseNode[];
      for (const n of nodes) if (n?.id && !found.some((x) => x.id === n.id)) found.push(n);
    } catch {
      /* 本地数据损坏忽略 */
    }
    for (const key of [`skey_added_cw_${c.id}`, `skey_lesson_extra_${c.id}`]) {
      try {
        const ids = JSON.parse(localStorage.getItem(key) ?? '[]') as string[];
        for (const id of ids) {
          if (!id || found.some((x) => x.id === id)) continue;
          const n = byId.get(id);
          if (n) found.push(n);
        }
      } catch {
        /* 本地数据损坏忽略 */
      }
    }
    if (found.length === 0) return c;
    changed = true;
    return { ...c, files: found };
  });
  return { courses: out, changed };
}

/** 读取本地删除墓碑（fid 集合） */
function loadDeletedFids(): Set<string> {
  try {
    const raw = localStorage.getItem(DELETED_FIDS_KEY);
    if (!raw) return new Set();
    const arr = JSON.parse(raw) as string[];
    return new Set(Array.isArray(arr) ? arr : []);
  } catch {
    return new Set();
  }
}

function loadAuth(): IAuthUser | null {
  try {
    const raw = localStorage.getItem(`${NS}:auth`);
    if (raw) return JSON.parse(raw) as IAuthUser;
  } catch {
    /* ignore */
  }
  return null;
}

function saveAuth(user: IAuthUser | null): void {
  try {
    if (user) localStorage.setItem(`${NS}:auth`, JSON.stringify(user));
    else localStorage.removeItem(`${NS}:auth`);
  } catch {
    /* ignore */
  }
}

export default function AppProvider({ children }: { children: ReactNode }) {
  const [data, setDataState] = useState<IAppData>(() => emptySeed());
  const [authUser, setAuthUser] = useState<IAuthUser | null>(() => loadAuth());
  const [cloudReady, setCloudReady] = useState(false); // 云端数据是否已加载（未就绪前不推送，避免覆盖云端）
  const [syncing, setSyncing] = useState(false);
  const loadedRef = useRef(false); // 是否完成首次云端加载
  const dataRef = useRef(data);
  useEffect(() => { dataRef.current = data; }, [data]);
  const syncingRef = useRef(syncing);
  useEffect(() => { syncingRef.current = syncing; }, [syncing]);

  // 云端数据就绪后：把本机保存的「每节课用过哪些课件」补进该课程的 files。
  // 老版本只把这份记录留在 localStorage，云端 files 一直是空，历史课程记录/前节内容/学员「上课内容」
  // 于是永远看不到课件。补齐后由 800ms 防抖同步写回服务器，换机器也能看到。
  useEffect(() => {
    if (!cloudReady) return;
    const cur = dataRef.current;
    const r = backfillCourseFiles(cur.courses, cur.courseware);
    if (!r.changed) return;
    setDataState((prev) => ({ ...prev, courses: r.courses }));
  }, [cloudReady]);

  // 启动：若存在 token，恢复会话并加载云端数据
  useEffect(() => {
    let cancelled = false;
    (async () => {
      // 没有 token 就是没有登录态：残留的登录信息必须一并清掉，
      // 否则界面停在「已登录」却每个请求都登录过期，重启也不会自己重新登录
      if (!getToken()) {
        setAuthUser(null);
        saveAuth(null);
        return;
      }
      try {
        const cloud = await loadCloudState();
        if (cancelled) return;
        setDataState((prev) => {
          const merged: IAppData = {
            ...prev,
            students: cloud.students ?? prev.students,
            archivedStudents: cloud.archivedStudents ?? prev.archivedStudents,
            courses: cloud.courses ? mergeCourses(prev.courses, cloud.courses) : prev.courses,
            schedule: cloud.schedule ?? prev.schedule,
            recharges: cloud.recharges ?? prev.recharges,
            scores: cloud.scores ?? prev.scores,
            settings: { ...prev.settings, ...(cloud.settings ?? {}) },
            announcement: cloud.announcement ?? prev.announcement,
          };
          return merged;
        });
        loadedRef.current = true;
        setCloudReady(true);
        // 打开软件就顺手续一次：避免「上次登录已接近 12 小时」时一进来就掉线
        void refreshToken();
        // 登录后/会话恢复后：学员与课程信息备份到本地
        void backupBusinessData(cloud, authUser?.username).catch(() => undefined);
      } catch (e) {
        // 只有登录态真的失效（401）才退出登录；断网/服务临时不可用保留登录态，下次轮询会补上
        const status = (e as { status?: number })?.status;
        if (status === 401 || !getToken()) {
          setToken(null);
          setAuthUser(null);
          saveAuth(null);
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  // 任何请求收到 401（token 过期 / 账号被禁用）→ api 层已清 token，这里同步清登录信息并回登录页。
  // 保证「重新登录一定从干净状态开始」，不会出现界面已登录却一直提示登录过期的情况。
  useEffect(() => {
    const onExpired = () => {
      setAuthUser((prev) => {
        if (prev) toast.error('登录已过期，请重新登录');
        return null;
      });
      saveAuth(null);
    };
    window.addEventListener(SESSION_EXPIRED_EVENT, onExpired);
    return () => window.removeEventListener(SESSION_EXPIRED_EVENT, onExpired);
  }, []);

  // 课件目录树本地持久化（文件本体已在 IndexedDB；目录树仅内存 → 重启后添加的课件丢失）
  useEffect(() => {
    try {
      localStorage.setItem(CW_STORAGE_KEY, JSON.stringify(data.courseware ?? {}));
    } catch {
      /* 忽略存储异常 */
    }
  }, [data.courseware]);

  // 学员数据本地持久化（重启恢复 + 与云端合并，防止新增学员消失）
  useEffect(() => {
    try {
      localStorage.setItem(STUDENTS_KEY, JSON.stringify(data.students ?? []));
      localStorage.setItem(ARCHIVED_KEY, JSON.stringify(data.archivedStudents ?? []));
    } catch {
      /* 忽略存储异常 */
    }
  }, [data.students, data.archivedStudents]);

  // 数据变更 → 防抖推送云端（排除 courseware / accounts / archivedStudents 本地部分）
  useEffect(() => {
    if (!cloudReady) return;
    if (!authUser) return;
    const timer = setTimeout(() => {
      void (async () => {
        if (syncing) return;
        const payload: IAppData = data;
        const snap = snapOfBusiness(payload);
        if (getLastSyncedSnap() === snap) return; // 无变化（含“已立即同步”的数据）
        setSyncing(true);
        try {
          await syncCloudState(payload);
          markLastSyncedSnap(snap);
        } catch (e) {
          console.error('[cloud sync] 保存失败：', e);
        } finally {
          setSyncing(false);
        }
      })();
    }, 800);
    return () => clearTimeout(timer);
  }, [data, cloudReady, authUser, syncing]);

  const setData: IAppDataApi['setData'] = useCallback((updater) => {
    setDataState((prev) => {
      const next = updater(prev);
      // 课次改动统一打修改时间戳：多窗口（首页/课堂/学员页）与手机端各自持有一份数据，
      // 合并时按 _t 取较新的一方。没有时间戳时"本地优先"会把另一个窗口刚写的完成状态、
      // 课件目录、内容整片盖回旧值（表现为：课已上完却显示待上课、上节课课件凭空丢失）
      if (!next || next.courses === prev.courses) return next;
      const prevById = new Map(prev.courses.map((c) => [c.id, c]));
      let stamped = false;
      const courses = next.courses.map((c) => {
        const p = prevById.get(c.id);
        if (!p) {
          if (c._t) return c;
          stamped = true;
          return { ...c, _t: Date.now() };
        }
        if (p === c || c._t === p._t) return c;
        stamped = true;
        return { ...c, _t: Date.now() };
      });
      return stamped ? { ...next, courses } : next;
    });
  }, []);

  const login: IAppDataApi['login'] = useCallback(
    async (username, password) => {
      const r = await cloudLogin(username, password);
      if (!r.ok) return { ok: false, message: r.message ?? '登录失败' };
      const user: IAuthUser = { username: r.user!.username, name: r.user!.name ?? r.user!.username };
      setAuthUser(user);
      saveAuth(user);
      // 登录成功后立刻续期一次：把 token 的有效期从现在起重新计时，
      // （旧实现登录后要等一分钟才第一次续期，token 一旦过期就再也没机会续上）
      await refreshToken();
      // 登录后加载云端数据
      try {
        const cloud = await loadCloudState();
        setDataState((prev) => {
          const tombstones = loadDeletedFids();
          const merged: IAppData = {
            ...prev,
            students: mergeStudents(cloud.students, prev.students, tombstones),
            archivedStudents: mergeStudents(cloud.archivedStudents, prev.archivedStudents, tombstones),
            courses: cloud.courses ? mergeCourses(prev.courses, cloud.courses) : prev.courses,
            schedule: cloud.schedule ?? prev.schedule,
            recharges: cloud.recharges ?? prev.recharges,
            scores: cloud.scores ?? prev.scores,
            settings: { ...prev.settings, ...(cloud.settings ?? {}) },
            announcement: cloud.announcement ?? prev.announcement,
          };
          return merged;
        });
        loadedRef.current = true;
        setCloudReady(true);
        // 登录后：学员与课程信息备份到本地（不阻塞登录）
        void backupBusinessData(cloud, username).catch(() => undefined);
      } catch (e) {
        // 登录本身成功但拉数据 401：说明这个 token 立刻被判失效，必须报错让用户重试，
        // 不能假装登录成功（旧实现会显示「登录成功」却读不到课表，用户只能反复重登）
        const status = (e as { status?: number })?.status;
        if (status === 401 || !getToken()) {
          setAuthUser(null);
          saveAuth(null);
          return { ok: false, message: (e as Error)?.message || '登录状态校验失败，请重新登录' };
        }
        // 网络等其他原因：仍放行（本地数据可用），后续轮询会补拉
        setCloudReady(true);
      }
      return { ok: true };
    },
    [],
  );

  const register: IAppDataApi['register'] = useCallback(async () => {
    // 云端账号由管理员创建；桌面端不再支持本地注册
    return false;
  }, []);

  const logout = useCallback(() => {
    setAuthUser(null);
    saveAuth(null);
    setToken(null);
  }, []);

  /** 手动刷新：从服务器拉取最新数据并合并到本地显示 */
  const refresh: IAppDataApi['refresh'] = useCallback(async () => {
    try {
      const cloud = await loadCloudState();
      setDataState((prev) => {
        const tombstones = loadDeletedFids();
        const merged: IAppData = {
          ...prev,
          students: mergeStudents(cloud.students, prev.students, tombstones),
          archivedStudents: mergeStudents(cloud.archivedStudents, prev.archivedStudents, tombstones),
          courses: cloud.courses ? mergeCourses(prev.courses, cloud.courses) : prev.courses,
          schedule: cloud.schedule ?? prev.schedule,
          recharges: cloud.recharges ?? prev.recharges,
          scores: cloud.scores ?? prev.scores,
          settings: { ...prev.settings, ...(cloud.settings ?? {}) },
          announcement: cloud.announcement ?? prev.announcement,
        };
        return merged;
      });
      return true;
    } catch {
      return false;
    }
  }, []);

  // 登录后：每 60 秒 + 窗口重新聚焦时自动刷新云端。
  // 校长端解除师生关系/新增学员/新排课等学校侧变更，老师端无需重启即可联动（如解除后学员移入历史学员）
  useEffect(() => {
    if (!authUser) return;
    let stop = false;
    const doAutoRefresh = async () => {
      try {
        // 先静默续期：软件开着不关，登录态一直有效，不会 12 小时到期突然掉线
        await refreshToken();
        // 续期失败且 token 已被清掉（401）：会话已失效，界面由 session-expired 事件带回登录页，
        // 这里不再继续拉数据（否则只会在后台刷一串 401）
        if (!getToken()) return;
        // 先推送本地变更（如删除课程/修改信息），再拉云端覆盖——
        // 避免"本地删除尚未上传就被云端旧数据覆盖"导致删除的课程刷新后复活
        if (!syncingRef.current) {
          const payload = dataRef.current;
          const snap = snapOfBusiness(payload);
          if (getLastSyncedSnap() !== snap) {
            await syncCloudState(payload);
            markLastSyncedSnap(snap);
          }
        }
        const cloud = await loadCloudState();
        if (stop) return;
        setDataState((prev) => {
          const tombstones = loadDeletedFids();
          const merged: IAppData = {
            ...prev,
            students: mergeStudents(cloud.students, prev.students, tombstones),
            archivedStudents: mergeStudents(cloud.archivedStudents, prev.archivedStudents, tombstones),
            courses: cloud.courses ? mergeCourses(prev.courses, cloud.courses) : prev.courses,
            schedule: cloud.schedule ?? prev.schedule,
            recharges: cloud.recharges ?? prev.recharges,
            scores: cloud.scores ?? prev.scores,
            settings: { ...prev.settings, ...(cloud.settings ?? {}) },
            announcement: cloud.announcement ?? prev.announcement,
          };
          return merged;
        });
      } catch {
        /* 网络抖动忽略，下次轮询再试 */
      }
    };
    const timer = setInterval(doAutoRefresh, 60000);
    window.addEventListener('focus', doAutoRefresh);
    return () => {
      stop = true;
      clearInterval(timer);
      window.removeEventListener('focus', doAutoRefresh);
    };
  }, [authUser]);

  return (
    <AppDataContext.Provider value={{ data, setData, authUser, login, register, logout, refresh }}>
      {children}
    </AppDataContext.Provider>
  );
}
