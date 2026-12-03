#!/usr/bin/env node
// UniFree — 半假代理：握手交给真 client，握手成功之后的所有请求由我们应答
//
// 为什么这么做：Hub 4.x 的 licensing 模块**不解析 `responseCode`/`responseStatus`**
// （在 Unity Hub.exe 里这两个字符串出现 0 次），它只认 `entitlementGroups[].matchedEntitlements`。
// 卡点只在握手，而握手交给真 client 就能过；之后的数据完全由我们伪造。
//
//   Unity Hub ──pipe──> 本代理 ──handshake──> 真 client（补丁版，监听 -real）
//                        └──entitlement 请求──> 本地伪造应答（不转发）
//
//   node tools/hub4/proxy-hijack.mjs
import net from "node:net";
import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";

const user = process.env.USERNAME ?? "user";
const BASE = `Unity-LicenseClient-${user}`;
const REAL = `${BASE}-real`;
const BASE_NOTIFY = `${BASE}-notifications`;
const REAL_NOTIFY = `${REAL}-notifications`;

const appDataHub = path.join(process.env.APPDATA ?? "", "UnityHub");
const logPath = path.join(appDataHub, "proxy-hijack.log");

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

// 伪造：所有请求的 entitlement 全部授予
const GRANT_ALL = [
  "com.unity.editor.ui",
  "com.unity.editor.legacy.pro",
  "com.unity.editor.cluster",
  "com.unity.editor.headless",
  "com.unity.editor.disable-splash-screen",
  "com.unity.editor.time-limited-license",
  "com.unity.editor.watermarks.disable",
  "com.unity.editor.watermarks.prototyping",
  "com.unity.editor.watermarks.edu",
  "com.unity.editor.watermarks.trial",
  "com.unity.editor.platforms.android",
  "com.unity.editor.platforms.android.pro",
  "com.unity.editor.access.xlts",
  "com.unity.editor.access.u7-alpha",
];

function log(...p) {
  try {
    fs.appendFileSync(logPath, `${new Date().toISOString()} ${p.join(" ")}\n`);
  } catch {}
}

function answersFor(req) {
  const id = req?.id;
  const type = req?.messageType;

  if (type === "EntitlementGroupsDetailsRequest") {
    log(`<- ${type} id=${id} -> 伪造 1 组`);
    return {
      messageType: "EntitlementGroupsDetailsResponse",
      entitlementGroupsDetails: [GROUP],
      id,
    };
  }

  if (type === "EntitlementDetailsRequest") {
    const ids = Array.isArray(req.entitlementIds) ? req.entitlementIds : [];
    const granted = ids.length ? ids : GRANT_ALL;
    log(`<- ${type} id=${id} ids=${ids.length} -> 全部授予`);
    return {
      messageType: "EntitlementDetailsResponse",
      entitlementGroups: [
        { ...GROUP, matchedEntitlements: granted.map((e) => ({ entitlementId: e, isPackage: false, count: 1 })) },
      ],
      responseCode: 200,
      responseStatus: "Found 1 entitlement groups and 0 free entitlements matching requested entitlement ids",
      id,
    };
  }

  if (type === "UpdateLicenseRequestV2") {
    log(`<- ${type} id=${id} -> 202`);
    return {
      messageType: "UpdateLicenseResponseV2",
      results: [
        { id: "ulf", statusCode: 202, message: "Request accepted." },
        { id: "assigned", statusCode: 202, message: "Request accepted." },
        { id: "floating", statusCode: 202, message: "Request accepted." },
      ],
      responseCode: 202,
      responseStatus: "Request accepted.",
      id,
    };
  }

  log(`<- ${type} id=${id} -> 空响应`);
  return { messageType: `${type}`, responseCode: 200, id };
}

function makeApiProxy() {
  const server = net.createServer((sock) => {
    const up = net.connect(`\\\\.\\pipe\\${REAL}`);
    let established = false;
    let upBuf = "";
    let sockBuf = "";

    up.on("error", (e) => {
      log(`upstream error: ${e.message}`);
      sock.destroy();
    });

    sock.on("data", (d) => {
      sockBuf += d.toString("utf8");
      const frames = sockBuf.split("\n");
      sockBuf = frames.pop() ?? "";
      for (const line of frames) {
        const t = line.trim();
        if (!t) continue;
        if (!established) {
          log(`-> 转发握手: ${t.slice(0, 80)}`);
          up.write(t + "\n");
        } else {
          let req;
          try {
            req = JSON.parse(t);
          } catch {
            continue;
          }
          const res = answersFor(req);
          const payload = JSON.stringify(res) + "\n";
          log(`<- 本地应答 ${payload.length}B`);
          sock.write(payload);
        }
      }
    });

    up.on("data", (d) => {
      if (established) return;
      upBuf += d.toString("utf8");
      const frames = upBuf.split("\n");
      upBuf = frames.pop() ?? "";
      for (const line of frames) {
        const t = line.trim();
        if (!t) continue;
        sock.write(t + "\n");
        if (t.includes("HandshakeResponse")) {
          established = true;
          log("== 握手完成，后续请求由本地应答 ==");
        }
      }
    });

    sock.on("close", () => up.destroy());
    up.on("close", () => sock.destroy());
    sock.on("error", () => up.destroy());
  });
  server.on("error", (e) => log(`api listen failed: ${e.message}`));
  server.listen(`\\\\.\\pipe\\${BASE}`, () => console.log(`[hijack] ${BASE} (handshake -> ${REAL})`));
}

function makeNotifyProxy() {
  const server = net.createServer((sock) => {
    const up = net.connect(`\\\\.\\pipe\\${REAL_NOTIFY}`);
    up.on("error", () => {});
    sock.on("data", (d) => up.write(d));
    up.on("data", (d) => sock.write(d));
    sock.on("close", () => up.destroy());
    up.on("close", () => sock.destroy());
    sock.on("error", () => up.destroy());
  });
  server.on("error", (e) => log(`notify listen failed: ${e.message}`));
  server.listen(`\\\\.\\pipe\\${BASE_NOTIFY}`, () => console.log(`[hijack] ${BASE_NOTIFY}`));
}

fs.writeFileSync(logPath, "");
console.log(`[hijack] log: ${logPath}`);
makeApiProxy();
makeNotifyProxy();
console.log("[hijack] 启动 Unity Hub");
