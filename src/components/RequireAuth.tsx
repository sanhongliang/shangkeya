import { Navigate, Outlet } from 'react-router-dom';
import type { ReactNode } from 'react';
import { useAppData } from '@/data/app-store';
import { getToken } from '@/api/client';

export default function RequireAuth({ children }: { children?: ReactNode }) {
  const { authUser } = useAppData();
  // 登录态 = 登录信息 + token 两者都在。只剩登录信息（token 已过期被清掉）时按未登录处理，
  // 直接回登录页，避免出现「界面已登录、每个请求都登录过期、重启也没用」的僵尸会话
  if (!authUser || !getToken()) return <Navigate to="/login" replace />;
  return children ? <>{children}</> : <Outlet />;
}
