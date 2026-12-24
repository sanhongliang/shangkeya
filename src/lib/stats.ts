// EXPORTS: formatDuration, formatMoney, computeRangeStats, effectivePrice, studentHoursStats, IRangeStats
import type { IAppData, ICourse, IStudent } from '@/data/types';
import { inRange } from './dates';

/** 学员课时统计：累计充值 / 已上课时 / 剩余课时 */
export interface IStudentHours {
  recharge: number;
  used: number;
  /** 剩余课时，允许负数：课时用超了又没续费 = 欠课时，压到 0 就看不出来了 */
  remaining: number;
}

/**
 * 由充值记录 + 已上课程动态算课时：剩余 = 买到的课时 − 已上课时。
 * 买到的课时 = ⌊累计充值 ÷ 课时单价⌋（单价 0 时按 0 算）。
 * 剩余为负说明课时用超了还没续费，原样返回负数。
 */
export function studentHoursStats(student: IStudent | null, data: IAppData): IStudentHours {
  if (!student) return { recharge: 0, used: 0, remaining: 0 };
  const recharge = data.recharges
    .filter((r) => r.studentId === student.id)
    .reduce((sum, r) => sum + r.amount, 0);
  const used =
    Math.round(
      (data.courses
        .filter((c) => c.studentId === student.id && c.done)
        .reduce((sum, c) => sum + c.durationMin, 0) /
        60) *
        10,
    ) / 10;
  const bought = student.price > 0 ? Math.floor(recharge / student.price) : 0;
  const remaining = Math.round((bought - used) * 10) / 10;
  return { recharge, used, remaining };
}

export interface IRangeStats {
  plannedHours: number;
  doneHours: number;
  plannedIncome: number;
  doneIncome: number;
  plannedCount: number;
  doneCount: number;
  plannedStudents: number;
  doneStudents: number;
}

export function formatDuration(totalMin: number): string {
  const h = Math.floor(totalMin / 60);
  const m = Math.round(totalMin % 60);
  if (h === 0) return `${m}分钟`;
  if (m === 0) return `${h}小时`;
  return `${h}小时${m}分钟`;
}

export function formatMoney(n: number): string {
  return `${Math.round(n)}元`;
}

/**
 * 某节课适用的小时价格（元/小时）。
 * 规则优先：学员设置了「有效、且该课日期落在规则区间内」的薪资规则时用规则金额；
 * 多条同时命中时取最后添加的一条（新规则优先）。没有命中任何规则才回落到原有 price。
 */
export function effectivePrice(student: IStudent, date: string): number {
  const rules = student.salaryRules ?? [];
  const hits: typeof rules = [];
  for (const r of rules) {
    if (!r.active) continue;
    if (r.start && date < r.start) continue;
    if (r.end && date > r.end) continue;
    hits.push(r);
  }
  if (hits.length === 0) return student.price;
  return hits[hits.length - 1].amount;
}

/**
 * 计算一段日期区间内的课时 / 收入 / 节数 / 人数统计（完成 vs 预排）。
 * 收入按学生课时价格 × 课时小时数计算；有薪资规则命中时按规则金额。
 */
export function computeRangeStats(
  courses: ICourse[],
  studentsById: Record<string, IStudent>,
  from: Date,
  to: Date,
): IRangeStats {
  const stats: IRangeStats = {
    plannedHours: 0,
    doneHours: 0,
    plannedIncome: 0,
    doneIncome: 0,
    plannedCount: 0,
    doneCount: 0,
    plannedStudents: 0,
    doneStudents: 0,
  };
  const plannedSet = new Set<string>();
  const doneSet = new Set<string>();

  for (const c of courses) {
    if (!inRange(c.date, from, to)) continue;
    const student = studentsById[c.studentId];
    const hours = c.durationMin / 60;
    const price = student ? effectivePrice(student, c.date) : 0;
    stats.plannedCount += 1;
    stats.plannedHours += hours;
    stats.plannedIncome += hours * price;
    if (student) plannedSet.add(student.id);
    if (c.done) {
      stats.doneCount += 1;
      stats.doneHours += hours;
      stats.doneIncome += hours * price;
      if (student) doneSet.add(student.id);
    }
  }
  stats.plannedStudents = plannedSet.size;
  stats.doneStudents = doneSet.size;
  return stats;
}
