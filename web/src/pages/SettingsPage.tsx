import { useEffect, useState, type ChangeEvent } from 'react';
import { useSearchParams } from 'react-router-dom';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import {
  Archive,
  CheckCircle2,
  Cpu,
  Download,
  Globe,
  Info,
  Lock,
  Monitor,
  Palette,
  RefreshCw,
  Search,
  Shield,
  Upload,
  Wifi,
} from 'lucide-react';
import { api } from '@/api/client';
import type { BackupExportResponse, BackupImportResponse, NetCheckResponse } from '@/api/types';
import { Badge, Button, Card, Spinner, cn, useToast } from '@/components/ui';
import { useTheme, type ThemeMode } from '@/lib/theme';

type SettingsTab = 'appearance' | 'device' | 'network' | 'backup' | 'security';

export function SettingsPage() {
  const [searchParams, setSearchParams] = useSearchParams();
  const queryClient = useQueryClient();
  const toast = useToast();
  const { mode, setMode } = useTheme();

  const tab = (searchParams.get('tab') as SettingsTab) || 'appearance';
  const setTab = (next: SettingsTab) => setSearchParams({ tab: next }, { replace: true });

  /* ---------- 设备机型 ---------- */
  const [devQuery, setDevQuery] = useState('');
  const [selectedBrand, setSelectedBrand] = useState('');
  const [selectedModel, setSelectedModel] = useState('');
  const [selectedPlatform, setSelectedPlatform] = useState('');
  const [devSaving, setDevSaving] = useState(false);

  const { data: devMeta, isPending: devPending, refetch: refetchDev } = useQuery({
    queryKey: ['device-meta'],
    queryFn: () => api.device(),
    enabled: tab === 'device',
  });

  const { data: devBrandRes } = useQuery({
    queryKey: ['device-brand', selectedBrand],
    queryFn: () => api.device({ brand: selectedBrand }),
    enabled: tab === 'device' && Boolean(selectedBrand),
  });

  const { data: devSearchRes } = useQuery({
    queryKey: ['device-search', devQuery],
    queryFn: () => api.device({ q: devQuery.trim() }),
    enabled: tab === 'device' && devQuery.trim().length >= 2,
  });

  const handleSaveDevice = async (clear = false) => {
    setDevSaving(true);
    try {
      await api.saveDevice(
        clear
          ? { model: null }
          : { model: selectedModel || devQuery.trim() || null, platform: selectedPlatform || undefined },
      );
      await refetchDev();
      await queryClient.invalidateQueries({ queryKey: ['overview'] });
      await queryClient.invalidateQueries({ queryKey: ['accounts'] });
      toast.push(clear ? '已恢复默认 ABI（arm64-v8a）' : '设备机型已更新并立即生效', 'success');
    } catch (err) {
      toast.push(err instanceof Error ? err.message : '保存机型失败', 'error');
    } finally {
      setDevSaving(false);
    }
  };

  /* ---------- 网络与出口代理 ---------- */
  const [proxyInput, setProxyInput] = useState('');
  const [proxySaving, setProxySaving] = useState(false);
  const [netChecking, setNetChecking] = useState(false);
  const [netCheckRes, setNetCheckRes] = useState<NetCheckResponse | null>(null);

  const { data: egress, refetch: refetchEgress } = useQuery({
    queryKey: ['egress-ip'],
    queryFn: api.egressIp,
    enabled: tab === 'network',
  });

  const { data: overview } = useQuery({
    queryKey: ['overview'],
    queryFn: api.overview,
  });

  useEffect(() => {
    if (overview?.proxy && !proxyInput) {
      setProxyInput(overview.proxy);
    }
  }, [overview?.proxy, proxyInput]);

  const handleSaveProxy = async (val: string) => {
    setProxySaving(true);
    try {
      const r = await api.saveEgress(val.trim());
      await queryClient.invalidateQueries({ queryKey: ['egress-ip'] });
      await queryClient.invalidateQueries({ queryKey: ['overview'] });
      toast.push(r.note || '出口代理已更新', 'success');
    } catch (err) {
      toast.push(err instanceof Error ? err.message : '保存代理失败', 'error');
    } finally {
      setProxySaving(false);
    }
  };

  const handleNetCheck = async () => {
    setNetChecking(true);
    try {
      const r = await api.netCheck();
      setNetCheckRes(r);
      toast.push('网络链路探测完成', 'info');
    } catch (err) {
      toast.push(err instanceof Error ? err.message : '链路探测失败', 'error');
    } finally {
      setNetChecking(false);
    }
  };

  /* ---------- 防锁号加密备份迁移 ---------- */
  const [expPass, setExpPass] = useState('');
  const [expPass2, setExpPass2] = useState('');
  const [expLoading, setExpLoading] = useState(false);
  const [expSummary, setExpSummary] = useState<BackupExportResponse['summary'] | null>(null);

  const [impPass, setImpPass] = useState('');
  const [impContent, setImpContent] = useState('');
  const [impFileName, setImpFileName] = useState('');
  const [impOverwrite, setImpOverwrite] = useState(false);
  const [impLoading, setImpLoading] = useState(false);
  const [impResult, setImpResult] = useState<BackupImportResponse | null>(null);

  const handleBackupExport = async () => {
    if (expPass.length < 6) {
      toast.push('加密口令至少需要 6 个字符', 'warn');
      return;
    }
    if (expPass !== expPass2) {
      toast.push('两次输入的加密口令不一致', 'warn');
      return;
    }
    setExpLoading(true);
    try {
      const res = await api.backupExport(expPass);
      setExpSummary(res.summary);
      const blob = new Blob([res.content], { type: 'text/plain;charset=utf-8' });
      const url = URL.createObjectURL(blob);
      const a = document.createElement('a');
      a.href = url;
      a.download = res.filename;
      a.click();
      URL.revokeObjectURL(url);
      setExpPass('');
      setExpPass2('');
      toast.push(`已导出加密迁移包：${res.filename}`, 'success');
    } catch (err) {
      toast.push(err instanceof Error ? err.message : '导出失败', 'error');
    } finally {
      setExpLoading(false);
    }
  };

  const handleFilePick = (ev: ChangeEvent<HTMLInputElement>) => {
    const file = ev.target.files?.[0];
    if (!file) return;
    setImpFileName(file.name);
    const reader = new FileReader();
    reader.onload = () => {
      if (typeof reader.result === 'string') setImpContent(reader.result.trim());
    };
    reader.readAsText(file);
  };

  const handleBackupImport = async () => {
    if (!impContent.trim() || !impPass) {
      toast.push('请选择迁移包文件并输入解密口令', 'warn');
      return;
    }
    setImpLoading(true);
    try {
      const res = await api.backupImport({
        passphrase: impPass,
        content: impContent.trim(),
        overwrite: impOverwrite,
      });
      setImpResult(res);
      setImpPass('');
      await queryClient.invalidateQueries();
      toast.push(
        `恢复成功：${res.importedAccounts} 个账号、${res.restoredDeviceIds} 个 device_id、${res.restoredPresets} 条预设`,
        'success',
      );
    } catch (err) {
      toast.push(err instanceof Error ? err.message : '导入失败', 'error');
    } finally {
      setImpLoading(false);
    }
  };

  return (
    <div className="space-y-5">
      <div>
        <h1 className="text-xl font-bold tracking-tight text-[var(--ink)]">系统设置</h1>
        <p className="text-xs text-[var(--muted)]">
          当前账号：{overview?.current?.label || '未登录'} · 版本 v{overview?.version || '—'}
        </p>
      </div>

      {/* Horizontal Tab Pill Bar (Qjrxy-main style) */}
      <div className="grid grid-cols-2 gap-1 rounded-2xl bg-[var(--subtle)] p-1 sm:grid-cols-5">
        {(
          [
            ['appearance', '外观主题', Palette],
            ['device', '设备机型', Cpu],
            ['network', '网络出口', Globe],
            ['backup', '备份迁移', Archive],
            ['security', '安全与关于', Shield],
          ] as const
        ).map(([key, label, Icon]) => (
          <button
            key={key}
            type="button"
            onClick={() => setTab(key)}
            className={cn(
              'inline-flex cursor-pointer items-center justify-center gap-1.5 rounded-xl py-2 text-xs font-medium transition-colors',
              tab === key
                ? 'bg-[var(--surface)] text-[var(--ink)] shadow-2xs'
                : 'text-[var(--muted)] hover:text-[var(--ink)]',
            )}
          >
            <Icon className="size-3.5" />
            {label}
          </button>
        ))}
      </div>

      {/* TAB 1: 外观主题 */}
      {tab === 'appearance' && (
        <Card className="p-6">
          <h2 className="text-base font-semibold text-[var(--ink)]">外观主题</h2>
          <p className="mt-0.5 text-xs text-[var(--muted)]">
            采用灰画布 + 浮层白卡设计，支持浅色、深色与跟随系统自动切换。
          </p>

          <div className="mt-5 grid grid-cols-1 gap-4 sm:grid-cols-3">
            {(
              [
                {
                  key: 'light' as ThemeMode,
                  title: '浅色',
                  desc: '灰画布 + 纯白浮层，日间高可读',
                  previewBg: 'bg-[#f7f8fa]',
                  previewCard: 'bg-white border-[#e6e7eb]',
                  bar: 'bg-[#10b981]',
                },
                {
                  key: 'dark' as ThemeMode,
                  title: '深色',
                  desc: '深炭灰界面，夜间低眩光',
                  previewBg: 'bg-[#0e1015]',
                  previewCard: 'bg-[#161922] border-[#262b36]',
                  bar: 'bg-[#34d399]',
                },
                {
                  key: 'system' as ThemeMode,
                  title: '跟随系统',
                  desc: '自动匹配操作系统深浅模式',
                  previewBg: 'bg-gradient-to-r from-[#f7f8fa] to-[#0e1015]',
                  previewCard: 'bg-white/90 dark:bg-[#161922] border-[var(--border)]',
                  bar: 'bg-[#10b981]',
                },
              ]
            ).map((opt) => (
              <button
                key={opt.key}
                type="button"
                onClick={() => setMode(opt.key)}
                className={cn(
                  'cursor-pointer rounded-2xl border p-4 text-left transition-all',
                  mode === opt.key
                    ? 'border-[var(--brand)] ring-2 ring-[var(--brand)]/25'
                    : 'border-[var(--border)] hover:border-[var(--border-strong)]',
                )}
              >
                <div className={cn('rounded-xl p-3', opt.previewBg)}>
                  <div className={cn('space-y-1.5 rounded-lg border p-2.5', opt.previewCard)}>
                    <div className={cn('h-2 w-14 rounded-full', opt.bar)} />
                    <div className="h-1.5 w-full rounded-full bg-gray-300/60" />
                    <div className="h-1.5 w-2/3 rounded-full bg-gray-300/40" />
                  </div>
                </div>
                <div className="mt-3 flex items-center justify-between">
                  <span className="text-sm font-semibold text-[var(--ink)]">{opt.title}</span>
                  {mode === opt.key && <Badge tone="success">当前</Badge>}
                </div>
                <p className="mt-0.5 text-[11px] text-[var(--muted)]">{opt.desc}</p>
              </button>
            ))}
          </div>
        </Card>
      )}

      {/* TAB 2: 设备机型 */}
      {tab === 'device' && (
        <Card className="space-y-4 p-6">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <h2 className="text-base font-semibold text-[var(--ink)]">账号设备机型（cpuModel）</h2>
              <p className="text-xs text-[var(--muted)]">
                按当前账号独立落盘，修改机型不会改变 device_id，不会触发 10121 锁号。
              </p>
            </div>
            <Badge tone={devMeta?.abiFallback ? 'warn' : 'success'}>
              当前发出：{devMeta?.cpuModel || 'arm64-v8a'}
            </Badge>
          </div>

          {devPending ? (
            <Spinner />
          ) : (
            <>
              <div className="grid grid-cols-1 gap-3 text-xs sm:grid-cols-2">
                <div className="rounded-xl bg-[var(--subtle)]/60 p-3">
                  <span className="text-[var(--muted)]">已绑定型号</span>
                  <div className="font-mono-num mt-1 font-semibold text-[var(--ink)]">
                    {devMeta?.model || '未设置（ABI 兜底）'}
                  </div>
                </div>
                <div className="rounded-xl bg-[var(--subtle)]/60 p-3">
                  <span className="text-[var(--muted)]">官方目录命中</span>
                  <div className="mt-1 font-semibold text-[var(--ink)]">
                    {devMeta?.catalogHit
                      ? `${devMeta.catalogHit.brand} ${devMeta.catalogHit.name} (${devMeta.catalogHit.codename})`
                      : `已内置 ${devMeta?.devices ?? 0} 条机型目录`}
                  </div>
                </div>
              </div>

              <div className="space-y-3 border-t border-[var(--border)] pt-4">
                <div className="relative">
                  <Search className="pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 text-[var(--muted)]" />
                  <input
                    value={devQuery}
                    onChange={(e) => setDevQuery(e.target.value)}
                    placeholder="搜索机型或代号，如 Xiaomi 13 / 2211133C..."
                    className="h-9 w-full rounded-xl border border-[var(--border)] bg-[var(--subtle)]/50 pr-3 pl-9 text-sm"
                  />
                </div>

                {(devSearchRes?.results?.length ?? 0) > 0 && (
                  <div className="flex flex-wrap gap-1.5">
                    {devSearchRes!.results.map((r) => (
                      <button
                        key={r.model}
                        type="button"
                        onClick={() => {
                          setSelectedModel(r.model);
                          setDevQuery(r.model);
                        }}
                        className="cursor-pointer rounded-lg border border-[var(--border)] bg-[var(--subtle)]/60 px-2.5 py-1 text-xs hover:border-[var(--brand)]"
                      >
                        {r.brand} {r.name} <span className="font-mono-num text-[var(--muted)]">({r.model})</span>
                      </button>
                    ))}
                  </div>
                )}

                <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
                  <select
                    value={selectedBrand}
                    onChange={(e) => {
                      setSelectedBrand(e.target.value);
                      setSelectedModel('');
                    }}
                    className="h-9 rounded-xl border border-[var(--border)] bg-[var(--subtle)]/50 px-3 text-sm"
                  >
                    <option value="">按品牌筛选…</option>
                    {(devMeta?.brands ?? []).map((b) => (
                      <option key={b.name} value={b.name}>
                        {b.name} ({b.count})
                      </option>
                    ))}
                  </select>

                  <select
                    value={selectedModel}
                    onChange={(e) => setSelectedModel(e.target.value)}
                    className="h-9 rounded-xl border border-[var(--border)] bg-[var(--subtle)]/50 px-3 text-sm"
                  >
                    <option value="">选择机型…</option>
                    {(devBrandRes?.results ?? []).map((m) => (
                      <option key={m.model} value={m.model}>
                        {m.name} ({m.model})
                      </option>
                    ))}
                  </select>

                  <select
                    value={selectedPlatform}
                    onChange={(e) => setSelectedPlatform(e.target.value)}
                    className="h-9 rounded-xl border border-[var(--border)] bg-[var(--subtle)]/50 px-3 text-sm"
                  >
                    <option value="">芯片平台（可选）</option>
                    {(devMeta?.platforms ?? []).map((p) => (
                      <option key={p.code} value={p.code}>
                        {p.code} → {p.soc} ({p.name})
                      </option>
                    ))}
                  </select>
                </div>

                <div className="flex flex-wrap gap-2">
                  <Button
                    variant="primary"
                    size="sm"
                    loading={devSaving}
                    onClick={() => void handleSaveDevice(false)}
                  >
                    应用机型配置
                  </Button>
                  <Button
                    variant="outline"
                    size="sm"
                    loading={devSaving}
                    onClick={() => void handleSaveDevice(true)}
                  >
                    恢复默认 ABI
                  </Button>
                </div>
              </div>
            </>
          )}
        </Card>
      )}

      {/* TAB 3: 网络出口与链路诊断 */}
      {tab === 'network' && (
        <Card className="space-y-5 p-6">
          <div>
            <h2 className="text-base font-semibold text-[var(--ink)]">出口代理与网络诊断</h2>
            <p className="text-xs text-[var(--muted)]">
              配置 HTTP CONNECT 代理后，业务提交、OBS 轨迹上传与极验 v4 请求将统一通过该出口发送。
            </p>
          </div>

          <div className="grid grid-cols-1 gap-3 text-xs sm:grid-cols-2">
            <div className="rounded-xl bg-[var(--subtle)]/60 p-3">
              <span className="text-[var(--muted)]">探测公网 IP</span>
              <div className="font-mono-num mt-1 font-semibold text-[var(--ink)]">
                {egress?.ok ? `${egress.ip} (${egress.source})` : '探测失败 / 离线'}
              </div>
            </div>
            <div className="rounded-xl bg-[var(--subtle)]/60 p-3">
              <span className="text-[var(--muted)]">当前代理状态</span>
              <div className="font-mono-num mt-1 font-semibold text-[var(--ink)]">
                {overview?.proxyDesc || '直连（未启用代理）'}
              </div>
            </div>
          </div>

          <div className="flex flex-col gap-2 sm:flex-row">
            <input
              value={proxyInput}
              onChange={(e) => setProxyInput(e.target.value)}
              placeholder="http://127.0.0.1:7890（留空清空回到直连）"
              className="font-mono-num h-9 flex-1 rounded-xl border border-[var(--border)] bg-[var(--subtle)]/50 px-3 text-sm"
            />
            <Button
              variant="primary"
              size="sm"
              loading={proxySaving}
              onClick={() => void handleSaveProxy(proxyInput)}
            >
              保存代理
            </Button>
            <Button
              variant="outline"
              size="sm"
              loading={proxySaving}
              onClick={() => {
                setProxyInput('');
                void handleSaveProxy('');
              }}
            >
              清除
            </Button>
            <Button variant="ghost" size="sm" onClick={() => void refetchEgress()}>
              <RefreshCw className="size-3.5" />
              重测 IP
            </Button>
          </div>

          <div className="border-t border-[var(--border)] pt-4">
            <div className="flex items-center justify-between">
              <span className="text-xs font-semibold text-[var(--ink)]">路网与瓦片源连通性测试</span>
              <Button variant="outline" size="sm" loading={netChecking} onClick={() => void handleNetCheck()}>
                <Wifi className="size-3.5" />
                运行链路自检
              </Button>
            </div>
            {netCheckRes && (
              <pre className="font-mono-num mt-3 overflow-x-auto rounded-xl bg-[var(--subtle)] p-3 text-[11px] text-[var(--ink)]">
                {JSON.stringify(netCheckRes, null, 2)}
              </pre>
            )}
          </div>
        </Card>
      )}

      {/* TAB 4: 防锁号加密备份迁移 */}
      {tab === 'backup' && (
        <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
          <Card className="space-y-4 p-6">
            <div>
              <div className="flex items-center gap-2">
                <Download className="size-4 text-[var(--brand)]" />
                <h2 className="text-base font-semibold text-[var(--ink)]">导出加密迁移包（.pfbackup）</h2>
              </div>
              <p className="mt-1 text-xs text-[var(--muted)]">
                将账号密码、各账号专属 <code>device_id</code>（换机不触发 10121 锁号）、设备机型、建筑禁区与路线预设打包，经 10 万轮迭代 KDF + AES-CBC + HMAC-SHA256 认证加密导出。
              </p>
            </div>

            <div className="space-y-3">
              <div>
                <label className="mb-1 block text-xs font-medium text-[var(--muted)]">
                  设置导出加密口令（至少 6 位）
                </label>
                <div className="relative">
                  <Lock className="pointer-events-none absolute top-1/2 left-3 size-3.5 -translate-y-1/2 text-[var(--muted)]" />
                  <input
                    type="password"
                    value={expPass}
                    onChange={(e) => setExpPass(e.target.value)}
                    placeholder="请牢记此口令，导入新机时需要"
                    className="h-9 w-full rounded-xl border border-[var(--border)] bg-[var(--subtle)]/50 pr-3 pl-8 text-sm"
                  />
                </div>
              </div>
              <div>
                <label className="mb-1 block text-xs font-medium text-[var(--muted)]">确认加密口令</label>
                <input
                  type="password"
                  value={expPass2}
                  onChange={(e) => setExpPass2(e.target.value)}
                  placeholder="再次输入口令"
                  className="h-9 w-full rounded-xl border border-[var(--border)] bg-[var(--subtle)]/50 px-3 text-sm"
                />
              </div>
              <Button
                variant="primary"
                className="w-full"
                loading={expLoading}
                onClick={() => void handleBackupExport()}
              >
                <Download className="size-4" />
                生成并下载 .pfbackup 迁移包
              </Button>
            </div>

            {expSummary && (
              <div className="rounded-xl border border-[var(--brand-border)] bg-[var(--brand-soft)]/60 p-3 text-xs text-[var(--brand-text)]">
                <div className="flex items-center gap-1.5 font-semibold">
                  <CheckCircle2 className="size-3.5" />
                  上次导出已包含：
                </div>
                <div className="font-mono-num mt-1">
                  {expSummary.accounts} 账号 · {expSummary.deviceIds} 个 device_id ·{' '}
                  {expSummary.deviceModels} 个机型 · {expSummary.presets} 条预设 ·{' '}
                  {expSummary.blockers} 块禁区
                </div>
              </div>
            )}
          </Card>

          <Card className="space-y-4 p-6">
            <div>
              <div className="flex items-center gap-2">
                <Upload className="size-4 text-[var(--brand)]" />
                <h2 className="text-base font-semibold text-[var(--ink)]">从迁移包恢复（换机无痛导入）</h2>
              </div>
              <p className="mt-1 text-xs text-[var(--muted)]">
                导入时会自动校验 HMAC 完整性，并用当前新机器的本机密钥重新加密保存所有账号密码。
              </p>
            </div>

            <div className="space-y-3">
              <div>
                <label className="mb-1 block text-xs font-medium text-[var(--muted)]">
                  选择 .pfbackup 文件
                </label>
                <input
                  type="file"
                  accept=".pfbackup,.txt"
                  onChange={handleFilePick}
                  className="block w-full cursor-pointer rounded-xl border border-[var(--border)] bg-[var(--subtle)]/40 px-3 py-2 text-xs text-[var(--ink)]"
                />
                {impFileName && (
                  <div className="mt-1 text-[11px] text-[var(--brand-text)]">已载入：{impFileName}</div>
                )}
              </div>

              <div>
                <label className="mb-1 block text-xs font-medium text-[var(--muted)]">
                  或直接粘贴迁移包文本（PFBACKUP1:...）
                </label>
                <textarea
                  rows={3}
                  value={impContent}
                  onChange={(e) => setImpContent(e.target.value)}
                  placeholder="PFBACKUP1:..."
                  className="font-mono-num w-full rounded-xl border border-[var(--border)] bg-[var(--subtle)]/50 p-2.5 text-xs"
                />
              </div>

              <div>
                <label className="mb-1 block text-xs font-medium text-[var(--muted)]">解密口令</label>
                <input
                  type="password"
                  value={impPass}
                  onChange={(e) => setImpPass(e.target.value)}
                  placeholder="输入导出时设置的口令"
                  className="h-9 w-full rounded-xl border border-[var(--border)] bg-[var(--subtle)]/50 px-3 text-sm"
                />
              </div>

              <label className="flex cursor-pointer items-center gap-2 text-xs text-[var(--muted)]">
                <input
                  type="checkbox"
                  checked={impOverwrite}
                  onChange={(e) => setImpOverwrite(e.target.checked)}
                />
                覆盖模式（勾选会清空本机原有账号和预设；默认安全合并）
              </label>

              <Button
                variant="brand"
                className="w-full"
                loading={impLoading}
                onClick={() => void handleBackupImport()}
              >
                <Upload className="size-4" />
                验证并导入恢复
              </Button>
            </div>

            {impResult && (
              <div className="rounded-xl border border-[var(--brand-border)] bg-[var(--brand-soft)]/60 p-3 text-xs text-[var(--brand-text)]">
                <div className="font-semibold">恢复完成</div>
                <div className="font-mono-num mt-1">
                  导入 {impResult.importedAccounts} 账号 · 恢复 {impResult.restoredDeviceIds} 个
                  device_id · {impResult.restoredModels} 个机型 · {impResult.restoredPresets} 条预设
                </div>
              </div>
            )}
          </Card>
        </div>
      )}

      {/* TAB 5: 安全与关于 */}
      {tab === 'security' && (
        <div className="space-y-4">
          <Card className="space-y-3 p-6 text-xs">
            <div className="flex items-center gap-2 text-sm font-semibold text-[var(--ink)]">
              <Shield className="size-4 text-[var(--brand)]" />
              控制台安全防护状态
            </div>
            <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
              <div className="rounded-xl bg-[var(--subtle)]/60 p-3">
                <div className="text-[var(--muted)]">访问模式</div>
                <div className="mt-1 font-semibold text-[var(--ink)]">
                  {overview?.authEnabled
                    ? '已开启口令保护（X-Pace-Token + 防爆破限流）'
                    : '仅限本机回环访问（已开启 Host 防 DNS Rebinding 校验）'}
                </div>
              </div>
              <div className="rounded-xl bg-[var(--subtle)]/60 p-3">
                <div className="text-[var(--muted)]">响应安全头</div>
                <div className="mt-1 font-semibold text-[var(--ink)]">
                  CSP / X-Frame-Options: DENY / nosniff 已启用
                </div>
              </div>
            </div>
            <p className="leading-relaxed text-[var(--muted)]">
              安全提醒：本地账号库（<code>~/.pace-forge/accounts.json</code>）与会话（<code>session.json</code>）保存着登录态与机器绑定加密后的密码。如需局域网或公网远程访问，请务必设置强{' '}
              <code>PACE_FORGE_TOKEN</code> 并套用 HTTPS 反向代理，切勿在明文 HTTP 下暴露给不可信网络。
            </p>
          </Card>

          <Card className="space-y-2 p-6 text-xs">
            <div className="flex items-center gap-2 text-sm font-semibold text-[var(--ink)]">
              <Info className="size-4" />
              关于 pace-forge
            </div>
            <div className="flex flex-wrap gap-2">
              <Badge tone="neutral">版本 v{overview?.version || '—'}</Badge>
              <Badge tone="info">协议基线 7.4.21</Badge>
              <Badge tone="neutral">前端 React 19 + TypeScript + Tailwind v4</Badge>
              <Badge tone="warn">混合许可：主体 MIT + 4 个核心文件 CC BY-NC 4.0（禁止商用）</Badge>
            </div>
            <p className="pt-1 leading-relaxed text-[var(--muted)]">
              <Monitor className="mr-1 inline size-3.5" />
              本项目为非官方协议研究客户端，所有请求由本机直发官方域名，无遥测、无中转。许可边界详见仓库{' '}
              <code>THIRD-PARTY.md</code>。
            </p>
          </Card>
        </div>
      )}
    </div>
  );
}
