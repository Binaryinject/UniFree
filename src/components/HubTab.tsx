import { useState, useEffect } from "react";
import { useTranslation } from "react-i18next";
import { invoke } from "@tauri-apps/api/core";
import {
  Alert, Box, Button, CircularProgress, Typography, Paper, Divider, Switch, FormControlLabel,
} from "@mui/material";
import { ShieldCheck, ArrowCounterClockwise, Warning, FolderOpen } from "@phosphor-icons/react";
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
  const [disableSignin, setDisableSignin] = useState(true);
  const [disableUpdate, setDisableUpdate] = useState(true);
  const [configBusy, setConfigBusy] = useState(false);
  const [guardStatus, setGuardStatus] = useState<string>("not_installed");
  const [guardBusy, setGuardBusy] = useState(false);
  const [restoringAll, setRestoringAll] = useState(false);

  useEffect(() => {
    loadHubPath();
    void loadHubConfig();
    void refreshGuard();
  }, [guardRefreshKey]);

  async function loadHubConfig() {
    try {
      const flags = await invoke<[boolean, boolean]>("get_hub_config_flags");
      setDisableSignin(flags[0]);
      setDisableUpdate(flags[1]);
    } catch (e) {
      addLog("error", `${t("log.scan_failed")}: ${e}`);
    }
  }

  /** 拨动开关即时写盘，不再有单独的「应用」按钮 */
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

  async function refreshGuard() {
    try {
      const s = await invoke<string>("get_fake_guard_status");
      setGuardStatus(s);
    } catch {
      setGuardStatus("not_installed");
    }
  }

  async function handleInstallGuard() {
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

  /** 从旧版本升级上来时，把编辑器 licensing client 的补丁还原掉 */
  async function handleRestoreAllEditors() {
    setRestoringAll(true);
    try {
      const msg = await invoke<string>("restore_all_editors");
      addLog("success", msg);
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
    } catch { /* ignore */ }
  }

  async function handleSelectHubPath(): Promise<boolean> {
    try {
      const path = await invoke<string>("select_hub_path");
      setHubPath(path);
      addLog("success", `Unity Hub path set: ${path}`);
      await onHubStatusChange();
      return true;
    } catch (e) {
      // User cancelled or error occurred
      if (e !== "No file selected" && e !== "No folder selected" && !String(e).includes("cancelled")) {
        addLog("error", `${t("log.select_hub_failed")}: ${e}`);
      }
      return false;
    }
  }

  async function handleResetHubPath() {
    try {
      await invoke("reset_hub_path");
      await loadHubPath();
      addLog("info", "Hub path reset to default");
      await onHubStatusChange();
    } catch (e) {
      addLog("error", `${e}`);
    }
  }

  async function handleRelaunchAsAdmin() {
    await relaunchAsAdmin(t, addLog);
  }

  return (
    <Box className="tab-content">
      {!isMac && !isAdmin && (
        <Alert
          severity="warning"
          icon={<Warning size={18} />}
          action={
            <Button color="inherit" size="small" onClick={handleRelaunchAsAdmin}>
              {t("app.run_as_admin")}
            </Button>
          }
          sx={{ mb: 1 }}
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
          sx={{ mb: 1 }}
        >
          {t("hub.not_found_hint")}
        </Alert>
      )}

      <Paper variant="outlined" sx={{ p: 2 }}>
        <Box sx={{ display: "flex", alignItems: "center", gap: 1, mb: 1 }}>
          <ShieldCheck size={20} />
          <Typography variant="subtitle1" fontWeight={600}>{t("hub.title")}</Typography>
          <StatusChip status={guardStatus} />
        </Box>
        <Typography variant="body2" color="text.secondary" sx={{ mb: 2 }}>
          {t("hub.desc")}
        </Typography>

        {/* Hub 安装位置 */}
        <Box sx={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 1 }}>
          <Box sx={{ minWidth: 0, flex: 1 }}>
            <Typography variant="body2">{t("hub.install_path")}</Typography>
            <Typography variant="caption" color="text.secondary" sx={{ wordBreak: "break-all" }}>
              {hubPath || t("hub.install_path_default")}
            </Typography>
          </Box>
          <Box sx={{ display: "flex", gap: 0.5 }}>
            <Button size="small" variant="outlined" onClick={handleSelectHubPath} startIcon={<FolderOpen size={14} />}>
              {t("hub.browse")}
            </Button>
            {hubPath && (
              <Button size="small" variant="text" onClick={handleResetHubPath}>
                {t("hub.reset")}
              </Button>
            )}
          </Box>
        </Box>

        <Divider sx={{ my: 1.5 }} />

        {/* Hub 自身行为开关：与许可无关，只写 hubConfig.json；拨动即生效 */}
        <Typography variant="caption" color="text.secondary" sx={{ display: "block", mb: 0.5 }}>
          {t("hub.config_patch_desc")}
        </Typography>

        <FormControlLabel
          control={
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
          }
          label={
            <Box>
              <Typography variant="body2">{t("hub.disable_signin")}</Typography>
              <Typography variant="caption" color="text.secondary">{t("hub.disable_signin_desc")}</Typography>
            </Box>
          }
        />

        <FormControlLabel
          sx={{ m: 0 }}
          control={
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
          }
          label={
            <Box>
              <Typography variant="body2">{t("hub.disable_update")}</Typography>
              <Typography variant="caption" color="text.secondary">{t("hub.disable_update_desc")}</Typography>
            </Box>
          }
        />

        <Divider sx={{ my: 1.5 }} />

        {/* 假 licensing client：Hub 4.x / 3.x 与编辑器统一走这套，不再修改任何 Unity 二进制 */}
        <Box sx={{ display: "flex", alignItems: "center", gap: 1, mb: 1 }}>
          <ShieldCheck size={18} />
          <Typography variant="body2" fontWeight={600}>{t("guard.title")}</Typography>
          <StatusChip status={guardStatus} />
        </Box>
        <Typography variant="caption" color="text.secondary" sx={{ display: "block", mb: 1.5 }}>
          {guardStatus === "unsupported" ? t("guard.unsupported_desc") : t("guard.desc")}
        </Typography>
        {guardStatus !== "unsupported" && (
          <>
            <Box sx={{ display: "flex", gap: 1, mb: 1 }}>
              <Button
                size="small"
                variant="contained"
                sx={{ flex: 1 }}
                startIcon={guardBusy ? <CircularProgress size={14} color="inherit" /> : <ShieldCheck size={14} />}
                disabled={guardBusy || guardStatus === "running"}
                onClick={handleInstallGuard}
              >
                {guardStatus === "running" ? t("guard.installed") : t("guard.install")}
              </Button>
              <Button
                size="small"
                variant="outlined"
                sx={{ flex: 1 }}
                startIcon={guardBusy ? <CircularProgress size={14} /> : <ArrowCounterClockwise size={14} />}
                disabled={guardBusy || guardStatus === "not_installed"}
                onClick={handleUninstallGuard}
              >
                {t("guard.uninstall")}
              </Button>
            </Box>
            {/* 从旧版本（改 client 二进制那套）升级上来时，把编辑器补丁还原掉 */}
            <Button
              size="small"
              variant="text"
              fullWidth
              startIcon={restoringAll ? <CircularProgress size={14} /> : <ArrowCounterClockwise size={14} />}
              disabled={restoringAll || (!isMac && !isAdmin)}
              onClick={handleRestoreAllEditors}
            >
              {restoringAll ? t("hub.restoring") : t("guard.restore_editors")}
            </Button>
          </>
        )}
      </Paper>
    </Box>
  );
}
