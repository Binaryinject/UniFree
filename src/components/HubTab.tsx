import { useState, useEffect, useRef, useCallback } from "react";
import { useTranslation } from "react-i18next";
import { invoke } from "@tauri-apps/api/core";
import {
  Alert, Box, Button, CircularProgress, Typography, Paper, Divider, Switch,
} from "@mui/material";
import {
  ShieldCheck, ArrowCounterClockwise, Warning, FolderOpen, Play, Stop, SlidersHorizontal,
} from "@phosphor-icons/react";
import type { LogEntry } from "../App";
import StatusChip from "./StatusChip";
import { isMac, relaunchAsAdmin } from "../utils/actions";

interface Props {
  addLog: (level: LogEntry["level"], message: string) => void;
  isAdmin: boolean;
  hubStatus: string;
  onHubStatusChange: () => Promise<string | null>;
  guardRefreshKey?: number;
}

export default function HubTab({ addLog, isAdmin, hubStatus, onHubStatusChange, guardRefreshKey = 0 }: Props) {
  const { t } = useTranslation();
  const [hubPath, setHubPath] = useState<string>("");
  const [disableSignin, setDisableSignin] = useState(false);
  const [disableUpdate, setDisableUpdate] = useState(false);
  const [configBusy, setConfigBusy] = useState(false);
  const [guardStatus, setGuardStatus] = useState<string>("not_installed");
  const [serviceElevated, setServiceElevated] = useState(false);
  const [guardBusy, setGuardBusy] = useState(false);
  const [restoringAll, setRestoringAll] = useState(false);
  const autoFixedElevatedRef = useRef(false);

  const refreshGuard = useCallback(async () => {
    try {
      const [s, elevated] = await Promise.all([
        invoke<string>("get_fake_guard_status"),
        invoke<boolean>("is_service_elevated"),
      ]);
      setGuardStatus(s);
      setServiceElevated(s === "running" && elevated);
      return { status: s, elevated: s === "running" && elevated };
    } catch {
      setGuardStatus("not_installed");
      setServiceElevated(false);
      return { status: "not_installed", elevated: false };
    }
  }, []);

  const restartService = useCallback(async () => {
    setGuardBusy(true);
    try {
      const msg = await invoke<string>("install_fake_guard");
      addLog("success", msg);
    } catch (e) {
      addLog("error", `${e}`);
    } finally {
      await refreshGuard();
      setGuardBusy(false);
    }
  }, [addLog, refreshGuard]);

  useEffect(() => {
    void loadHubPath();
    void loadHubConfig();
    void (async () => {
      const res = await refreshGuard();
      if (!isMac && res.elevated && !autoFixedElevatedRef.current) {
        autoFixedElevatedRef.current = true;
        addLog("warn", t("guard.auto_fixing_elevated"));
        await restartService();
      }
    })();
  }, [guardRefreshKey, refreshGuard, restartService, addLog, t]);

  async function loadHubConfig() {
    try {
      const flags = await invoke<[boolean, boolean]>("get_hub_config_flags");
      setDisableSignin(flags[0]);
      setDisableUpdate(flags[1]);
    } catch (e) {
      addLog("error", `${t("log.scan_failed")}: ${e}`);
    }
  }

  async function applyConfig(nextSignin: boolean, nextUpdate: boolean) {
    setConfigBusy(true);
    try {
      const msg = await invoke<string>("apply_hub_config", {
        disableSignin: nextSignin,
        disableUpdate: nextUpdate,
      });
      addLog("success", msg);
    } catch (e) {
      addLog("error", `${e}`);
      await loadHubConfig();
    } finally {
      setConfigBusy(false);
    }
  }

  async function handleInstallGuard() {
    await restartService();
  }

  async function handleUninstallGuard() {
    setGuardBusy(true);
    try {
      const msg = await invoke<string>("uninstall_fake_guard");
      addLog("success", msg);
    } catch (e) {
      addLog("error", `${e}`);
    } finally {
      await refreshGuard();
      setGuardBusy(false);
    }
  }

  async function handleRestoreAllEditors() {
    setRestoringAll(true);
    try {
      const msg = await invoke<string>("restore_all_editors");
      const level = msg.includes("失败") ? "warn" : "success";
      addLog(level, msg);
    } catch (e) {
      addLog("error", `${e}`);
    } finally {
      setRestoringAll(false);
    }
  }

  async function loadHubPath() {
    try {
      const path = await invoke<string>("get_hub_path");
      setHubPath(path);
    } catch {
      /* ignore */
    }
  }

  async function handleSelectHubPath() {
    try {
      const path = await invoke<string>("select_hub_path");
      setHubPath(path);
      addLog("success", `${t("log.hub_path_set")}: ${path}`);
      await onHubStatusChange();
    } catch (e) {
      if (e !== "No file selected" && e !== "No folder selected" && !String(e).includes("cancelled")) {
        addLog("error", `${t("log.select_hub_failed")}: ${e}`);
      }
    }
  }

  async function handleResetHubPath() {
    try {
      await invoke("reset_hub_path");
      await loadHubPath();
      addLog("info", t("log.hub_path_reset"));
      await onHubStatusChange();
    } catch (e) {
      addLog("error", `${e}`);
    }
  }

  const isRunning = guardStatus === "running";
  const isUnsupported = guardStatus === "unsupported";

  return (
    <Box className="tab-content">
      {!isMac && serviceElevated && (
        <Alert
          severity="error"
          icon={<Warning size={18} />}
          action={
            <Button
              color="inherit"
              size="small"
              disabled={guardBusy}
              onClick={handleInstallGuard}
            >
              {t("guard.restart_normal")}
            </Button>
          }
          sx={{ py: 0.25 }}
        >
          {t("guard.elevated_warning")}
        </Alert>
      )}

      {!isMac && !isAdmin && (
        <Alert
          severity="warning"
          icon={<Warning size={18} />}
          action={
            <Button color="inherit" size="small" onClick={() => void relaunchAsAdmin(t, addLog)}>
              {t("app.run_as_admin")}
            </Button>
          }
          sx={{ py: 0.25 }}
        >
          {t("app.admin_hint")}
        </Alert>
      )}

      {hubStatus === "not_found" && (
        <Alert
          severity="warning"
          icon={<FolderOpen size={18} />}
          action={
            <Button color="inherit" size="small" onClick={handleSelectHubPath}>
              {t("hub.select_path")}
            </Button>
          }
          sx={{ py: 0.25 }}
        >
          {t("hub.not_found_hint")}
        </Alert>
      )}

      {/* 卡片 1：本地许可服务主卡片 */}
      <Paper variant="outlined" sx={{ p: 2 }}>
        <Box sx={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 1.5 }}>
          <Box sx={{ display: "flex", alignItems: "center", gap: 1.25, minWidth: 0 }}>
            <Box
              sx={{
                width: 36,
                height: 36,
                borderRadius: 2.25,
                display: "flex",
                alignItems: "center",
                justifyContent: "center",
                flexShrink: 0,
                bgcolor: serviceElevated
                  ? "rgba(239, 68, 68, 0.14)"
                  : isRunning
                    ? "rgba(34, 197, 94, 0.14)"
                    : "rgba(59, 130, 246, 0.12)",
                color: serviceElevated ? "#ef4444" : isRunning ? "#22c55e" : "primary.main",
              }}
            >
              <ShieldCheck size={20} weight="duotone" />
            </Box>
            <Box sx={{ minWidth: 0 }}>
              <Box sx={{ display: "flex", alignItems: "center", gap: 1 }}>
                <Typography variant="subtitle1" fontWeight={600} lineHeight={1.25}>
                  {t("guard.title")}
                </Typography>
                <StatusChip status={serviceElevated ? "elevated" : guardStatus} />
              </Box>
              <Typography variant="caption" color="text.secondary" sx={{ display: "block", mt: 0.35 }}>
                {isUnsupported ? t("guard.unsupported_desc") : t("guard.desc")}
              </Typography>
            </Box>
          </Box>

          {!isUnsupported && (
            <Box sx={{ flexShrink: 0 }}>
              {isRunning ? (
                <Button
                  size="small"
                  variant="outlined"
                  color="inherit"
                  startIcon={guardBusy ? <CircularProgress size={14} color="inherit" /> : <Stop size={14} weight="fill" />}
                  disabled={guardBusy}
                  onClick={handleUninstallGuard}
                  sx={{ minWidth: 86 }}
                >
                  {t("guard.uninstall")}
                </Button>
              ) : (
                <Button
                  size="small"
                  variant="contained"
                  disableElevation
                  startIcon={guardBusy ? <CircularProgress size={14} color="inherit" /> : <Play size={14} weight="fill" />}
                  disabled={guardBusy}
                  onClick={handleInstallGuard}
                  sx={{ minWidth: 86 }}
                >
                  {t("guard.install")}
                </Button>
              )}
            </Box>
          )}
        </Box>

        {!isUnsupported && (
          <>
            <Divider sx={{ my: 1.5 }} />
            <Box sx={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 1 }}>
              <Typography variant="caption" color="text.secondary">
                {t("guard.restore_hint")}
              </Typography>
              <Button
                size="small"
                variant="text"
                color="inherit"
                startIcon={restoringAll ? <CircularProgress size={13} /> : <ArrowCounterClockwise size={14} />}
                disabled={restoringAll || (!isMac && !isAdmin)}
                onClick={handleRestoreAllEditors}
                sx={{ color: "text.secondary", flexShrink: 0, "&:hover": { color: "text.primary" } }}
              >
                {restoringAll ? t("guard.restoring") : t("guard.restore_editors")}
              </Button>
            </Box>
          </>
        )}
      </Paper>

      {/* 卡片 2：Unity Hub 路径与行为设置 */}
      <Paper variant="outlined" sx={{ p: 2 }}>
        <Box sx={{ display: "flex", alignItems: "center", gap: 0.75, mb: 1.25 }}>
          <SlidersHorizontal size={15} />
          <Typography variant="subtitle2" fontWeight={600}>
            {t("hub.settings_title")}
          </Typography>
        </Box>

        {/* 行 1：Unity Hub 位置 */}
        <Box sx={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 1.5, py: 0.25 }}>
          <Box sx={{ minWidth: 0, flex: 1 }}>
            <Typography variant="body2" fontWeight={500}>
              {t("hub.install_path")}
            </Typography>
            <Typography
              variant="caption"
              color="text.secondary"
              sx={{
                display: "block",
                fontFamily: 'ui-monospace, "SF Mono", Consolas, monospace',
                fontSize: 11.5,
                wordBreak: "break-all",
              }}
            >
              {hubPath || t("hub.install_path_default")}
            </Typography>
          </Box>
          <Box sx={{ display: "flex", alignItems: "center", gap: 0.5, flexShrink: 0 }}>
            <Button size="small" variant="outlined" onClick={handleSelectHubPath} startIcon={<FolderOpen size={14} />}>
              {t("hub.browse")}
            </Button>
            {hubPath && (
              <Button size="small" variant="text" color="inherit" onClick={handleResetHubPath} sx={{ color: "text.secondary", minWidth: 48 }}>
                {t("hub.reset")}
              </Button>
            )}
          </Box>
        </Box>

        <Divider sx={{ my: 1.25 }} />

        {/* 行 2：免登录 */}
        <Box sx={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 1.5, py: 0.25 }}>
          <Box sx={{ minWidth: 0 }}>
            <Typography variant="body2" fontWeight={500}>
              {t("hub.disable_signin")}
            </Typography>
            <Typography variant="caption" color="text.secondary">
              {t("hub.disable_signin_desc")}
            </Typography>
          </Box>
          <Switch
            checked={disableSignin}
            onChange={(e) => {
              const next = e.target.checked;
              setDisableSignin(next);
              void applyConfig(next, disableUpdate);
            }}
            disabled={configBusy}
            size="small"
          />
        </Box>

        <Divider sx={{ my: 1.25 }} />

        {/* 行 3：屏蔽升级 */}
        <Box sx={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 1.5, py: 0.25 }}>
          <Box sx={{ minWidth: 0 }}>
            <Typography variant="body2" fontWeight={500}>
              {t("hub.disable_update")}
            </Typography>
            <Typography variant="caption" color="text.secondary">
              {t("hub.disable_update_desc")}
            </Typography>
          </Box>
          <Switch
            checked={disableUpdate}
            onChange={(e) => {
              const next = e.target.checked;
              setDisableUpdate(next);
              void applyConfig(disableSignin, next);
            }}
            disabled={configBusy}
            size="small"
          />
        </Box>
      </Paper>
    </Box>
  );
}
