import { invoke } from "@tauri-apps/api/core";
import type { TFunction } from "i18next";
import type { LogEntry } from "../App";

export type AddLog = (level: LogEntry["level"], message: string) => void;

/** 运行平台 */
export const isMac = typeof navigator !== "undefined" && /Mac/i.test(navigator.userAgent);

export async function relaunchAsAdmin(t: TFunction, addLog: AddLog) {
  try {
    await invoke("relaunch_as_admin");
    addLog("info", t("log.admin_relaunch_started"));
  } catch (e) {
    addLog("error", `${t("log.admin_relaunch_failed")}: ${e}`);
  }
}
