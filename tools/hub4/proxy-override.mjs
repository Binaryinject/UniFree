#!/usr/bin/env node
// UniFree — 混合代理：转发到原版 licensing client，但把许可响应改写成"已授权"
//
// 用途：验证 Hub 是否只认响应内容（不认 client 身份）。后端刻意用 **未补丁** 的
// WindowsApps 原版 client，它本来会返回 `status: Invalid` / `responseCode 404`，
// 这里在 S>C 方向替换成合法的 entitlement group —— 如果 Hub 变成已授权，说明
// 假 client 这条路成立，剩下的只是把握手也自己实现。
//
//   node tools/hub4/proxy-override.mjs
//   node tools/hub4/proxy-override.mjs --no-client   # 后端 client 已在 -real 监听
import net from "node:net";
import fs from "node:fs";
import path from "node:path";
import { spawn } from "node:child_process";

const user = process.env.USERNAME ?? "user";
const BASE = `Unity-LicenseClient-${user}`;
const REAL = `${BASE}-real`;
const BASE_NOTIFY = `${BASE}-notifications`;
const REAL_NOTIFY = `${REAL}-notifications`;

const appDataHub = path.join(process.env.APPDATA ?? "", "UnityHub");
const logPath = path.join(appDataHub, "proxy-override.log");

// 后端：WindowsApps 里的原版 client（未打补丁）
function stockClientExe() {
  try {
    const info = JSON.parse(fs.readFileSync(path.join(appDataHub, "hubInfo.json"), "utf8"));
    const dir = path.join(path.dirname(info.executablePath), "UnityLicensingClient_V1");
    const exe = path.join(dir, "Unity.Licensing.Client.exe");
    if (fs.existsSync(exe)) return exe;
  } catch {}
  return null;
}

const GROUP = {
  productName: "Unity Pro",
  productType: "Unknown",
  entitlementGroupId: "F4-I0SA-6VDD-WI39-41QP-XXXX",
  entitlementGroupIdHash: "23ea41e9f617830b2e7b1b876977c2e7dcba6205",
  licenseType: "ULF",
  licenseFilePath: "C:\\ProgramData\\Unity\\Unity_lic.ulf",
  startDate: "",
  expirationDate: "",
  subscriptionEndDate: "",
  updateDate: "",
  status: "Valid",
  organizationId: "",
  organizationName: "",
  organizationSlug: "",
  namespace: "",
  subsGroup: "",
  validationErrors: [],
};

function log(...p) {
  try {
    fs.appendFileSync(logPath, `${new Date().toISOString()} ${p.join(" ")}\n`);
  } catch {}
}

const lastRequests = new Map(); // id -> request

/** 把 client 的响应改写成"有效" */
function rewriteResponse(obj) {
  if (!obj || typeof obj !== "object") return null;

  if (obj.messageType === "EntitlementGroupsDetailsResponse") {
    const before = JSON.stringify(obj).length;
    const groups = Array.isArray(obj.entitlementGroupsDetails) ? obj.entitlementGroupsDetails : [];
    obj.entitlementGroupsDetails = groups.length
      ? groups.map((g) => ({ ...g, status: "Valid", validationErrors: [] }))
      : [GROUP];
    log(`rewrite groups: ${groups.map((g) => g.productName + ":" + g.status).join(",") || "(empty)"} -> Valid`);
    return { obj, before, after: JSON.stringify(obj).length };
  }

  if (obj.messageType === "EntitlementDetailsResponse") {
    const req = lastRequests.get(obj.id) ?? {};
    const ids = Array.isArray(req.entitlementIds) ? req.entitlementIds : ["com.unity.editor.ui"];
    const before = JSON.stringify(obj).length;
    obj.entitlementGroups = [
      { ...GROUP, matchedEntitlements: ids.map((id) => ({ entitlementId: id, isPackage: false, count: 1 })) },
    ];
    obj.responseCode = 200;
    obj.responseStatus = `Found 1 entitlement groups and 0 free entitlements matching requested entitlement ids`;
    log(`rewrite details(id=${obj.id}): 404 -> 200, ${ids.length} entitlement(s)`);
    return { obj, before, after: JSON.stringify(obj).length };
  }

  return null;
}

function makeProxy(listenName, targetName, label, rewrite) {
  const server = net.createServer((sock) => {
    const up = net.connect(`\\\\.\\pipe\\${targetName}`);
    up.on("error", (e) => {
      log(`[${label}] upstream error: ${e.message}`);
      sock.destroy();
    });
    sock.on("error", () => up.destroy());
    sock.on("data", (d) => {
      // 记录请求，供按 id 改写响应
      const text = d.toString("utf8");
      for (const line of text.split("\n")) {
        const t = line.trim();
        if (!t) continue;
        try {
          const q = JSON.parse(t);
          if (q && q.id !== undefined) lastRequests.set(q.id, q);
        } catch {}
      }
      up.write(d);
    });
    up.on("data", (d) => {
      if (!rewrite) return sock.write(d);
      const text = d.toString("utf8");
      const out = [];
      for (const line of text.split("\n")) {
        const t = line.trim();
        if (!t) continue;
        let obj;
        try {
          obj = JSON.parse(t);
        } catch {
          out.push(line);
          continue;
        }
        const r = rewrite(obj);
        out.push(r ? JSON.stringify(r.obj) : JSON.stringify(obj));
      }
      if (out.length) sock.write(out.join("\n") + "\n");
      else sock.write(d);
    });
    sock.on("close", () => up.destroy());
    up.on("close", () => sock.destroy());
  });
  server.on("error", (e) => log(`[${label}] listen ${listenName} failed: ${e.message}`));
  server.listen(`\\\\.\\pipe\\${listenName}`, () => console.log(`[proxy] ${listenName} -> ${targetName}`));
}

fs.writeFileSync(logPath, "");
console.log(`[override] log: ${logPath}`);

const noClient = process.argv.includes("--no-client");
let child = null;
if (!noClient) {
  const exe = stockClientExe();
  if (!exe) {
    console.error("找不到原版 client（hubInfo.json / UnityLicensingClient_V1）");
    process.exit(1);
  }
  console.log(`[backend] ${exe} --namedPipe ${REAL}`);
  child = spawn(exe, ["--namedPipe", REAL, "--cloudEnvironment", "production"], {
    cwd: path.dirname(exe),
    windowsHide: true,
    stdio: "ignore",
  });
  child.on("exit", (c) => console.log(`[backend] exited ${c}`));
}

setTimeout(() => {
  makeProxy(BASE, REAL, "api", rewriteResponse);
  makeProxy(BASE_NOTIFY, REAL_NOTIFY, "notify", null);
  console.log("[ready] 启动 Unity Hub");
}, 2500);

const stop = () => {
  if (child?.pid) {
    try {
      process.kill(child.pid);
    } catch {}
  }
  process.exit(0);
};
process.on("SIGINT", stop);
process.on("SIGTERM", stop);
