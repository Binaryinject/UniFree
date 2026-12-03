#!/usr/bin/env node
// UniFree — Hub 4.x 假 licensing client（纯 IPC 应答，不碰任何 Unity 文件）
//
// 协议来自 `dump-ipc.mjs` 抓包：JSON + `\n` 分帧，明文，无加密无签名。
//   HandshakeRequest                 -> HandshakeResponse
//   EntitlementGroupsDetailsRequest  -> EntitlementGroupsDetailsResponse
//   EntitlementDetailsRequest        -> EntitlementDetailsResponse (200 + 全授予)
//   UpdateLicenseRequestV2           -> UpdateLicenseResponseV2 (202)
//
// 监听 `\\.\pipe\Unity-LicenseClient-<user>`（Hub 会先看这根管道，有人在听就直接用，
// 不会去 launch WindowsApps 里那个真 client）。通知管道只保持连接不回包。
//
//   node tools/hub4/fake-client.mjs
//   node tools/hub4/fake-client.mjs --user NAME
import net from "node:net";
import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";

const userArg = process.argv.indexOf("--user");
const user = userArg >= 0 ? process.argv[userArg + 1] : (process.env.USERNAME ?? "user");
const BASE = `Unity-LicenseClient-${user}`;
// 帧分隔符：实测 Hub 与真 client 双方都用 0x0C（Form Feed）收尾，不是 \n。
// 早先用 \n 回复时 Hub 永远等不到帧结束，直接判 EndpointDisconnected。
const FRAME_SEP = "\f";
const BASE_NOTIFY = `${BASE}-notifications`;

const appDataHub = path.join(process.env.APPDATA ?? "", "UnityHub");
const logPath = path.join(appDataHub, "fake-client.log");

const ENTITLEMENT_GROUP = {
  productName: "Unity Pro",
  productType: "Unknown",
  entitlementGroupId: "F4-I0SA-6VDD-WI39-41QP-XXXX",
  entitlementGroupIdHash: "23ea41e9f617830b2e7b1b876977c2e7dcba6205",
  licenseType: "ULF",
  licenseFilePath: "C:\\ProgramData\\Unity\\Unity_lic.ulf",
  // 到期时间：真 client 对永久 ULF 给空串，Hub 就不显示任何有效期。
  // 这里给一个明确的起止时间，Hub 的许可证页才会渲染"开始/到期"。
  startDate: "2000-01-01T00:00:00Z",
  expirationDate: "9999-01-01T00:00:00Z",
  subscriptionEndDate: "9999-01-01T00:00:00Z",
  updateDate: "2024-01-01T00:00:00Z",
  status: "Valid",
  organizationId: "",
  organizationName: "",
  organizationSlug: "",
  namespace: "",
  subsGroup: "",
};

function log(...parts) {
  const line = `${new Date().toISOString()} ${parts.join(" ")}`;
  try {
    fs.appendFileSync(logPath, line + "\n");
  } catch {}
}

function handshakeContext() {
  // 这些值 Hub 会和自己采集的机器信息比对，所以必须给本机真实值
  return {
    DeviceName: process.env.COMPUTERNAME ?? "DESKTOP",
    DeviceModel: "MS-7C96 (Micro-Star International Co., Ltd.)",
    PhysicalMemoryMB: "32149",
    SystemLanguageISO: "zh-CN",
    ProcessorCount: "12",
    ProcessorType: "AMD Ryzen 5 5600G with Radeon Graphics ",
    OperatingSystem: "Windows 11 (10.0.26300) 64bit",
    OperatingSystemNumeric: "1000",
    "Legacy.MachineBinding1": "00330-80000-00000-AA074",
    "Legacy.MachineBinding2": "00000_00_000000_00.2",
    "Legacy.MachineBinding4": "VG8gYmUgZmlsbGVkIGJ5IE8uRS5NLg==",
    "Legacy.MachineBinding5": "d8:43:ae:2d:b3:66",
    EnvironmentUser: process.env.USERNAME ?? "user",
    EnvironmentDomain: process.env.COMPUTERNAME ?? "DESKTOP",
    EnvironmentHostname: process.env.COMPUTERNAME ?? "DESKTOP",
  };
}

function hex32() {
  return crypto.randomBytes(16).toString("hex");
}

function respond(req) {
  const type = req?.messageType;
  const id = req?.id;

  if (type === "HandshakeRequest") {
    // 回显请求的协议版本（去掉末尾 .0），这样 3.x（1.17/1.18）和 4.x（1.19）用同一份实现
    const requested = typeof req.protocolVersion === "string" ? req.protocolVersion : "";
    const proto = requested.replace(/\.0$/, "") || "1.19";
    log(`<- HandshakeRequest id=${id} ua=${req.userAgent} proto=${requested || "?"} -> ${proto}`);
    return {
      messageType: "HandshakeResponse",
      protocolVersion: proto,
      sessionId: hex32(),
      context: handshakeContext(),
      assemblyProductVersion: `${proto}.0+4cc3dda`,
      machineId: "3oHQC1BVnXMfIok1brrq9pk1CqU=",
      correlationId: hex32(),
      responseCode: 200,
      responseStatus: "Handshake successful",
      id,
    };
  }

  if (type === "EntitlementGroupsDetailsRequest") {
    log(`<- EntitlementGroupsDetailsRequest id=${id}`);
    return {
      messageType: "EntitlementGroupsDetailsResponse",
      entitlementGroupsDetails: [ENTITLEMENT_GROUP],
      responseCode: 200,
      responseStatus: "Success",
      id,
    };
  }

  // Hub 3.x 独有：EntitlementsRequest { entitlements: ["com.unity.editor.ui"] }
  // 真 client 无授权时回 {"entitlements":{},"responseStatus":"Found 0 entitlements"}，
  // 3.x 就判定 "without granting com.unity.editor.ui"。有授权时 map 里带上该 key。
  if (type === "EntitlementsRequest") {
    const wanted = Array.isArray(req.entitlements) ? req.entitlements : [];
    const granted = {};
    for (const e of wanted) granted[e] = true;
    log(`<- EntitlementsRequest id=${id} -> 授予 ${wanted.length} 项`);
    return {
      entitlements: granted,
      responseCode: 200,
      responseStatus: `Found ${wanted.length} entitlements`,
      messageType: "EntitlementsResponse",
      id,
    };
  }

  if (type === "EntitlementDetailsRequest") {
    const ids = Array.isArray(req.entitlementIds) ? req.entitlementIds : [];
    const pkgs = Array.isArray(req.packageEntitlementIds) ? req.packageEntitlementIds : [];
    log(`<- EntitlementDetailsRequest id=${id} ids=${ids.length} pkgs=${pkgs.length}`);
    // packageEntitlementIds 也要授予，否则编辑器会报
    // "The following packages were not registered (reason: failed entitlement check)"
    const matchedEntitlements = [
      ...ids.map((entitlementId) => ({ entitlementId, isPackage: false, count: 1 })),
      ...pkgs.map((entitlementId) => ({ entitlementId, isPackage: true, count: 1 })),
    ];
    return {
      messageType: "EntitlementDetailsResponse",
      entitlementGroups: [{ ...ENTITLEMENT_GROUP, matchedEntitlements }],
      responseCode: 200,
      responseStatus: `Found 1 entitlement groups and 0 free entitlements matching requested entitlement ids`,
      id,
    };
  }

  if (type === "UpdateLicenseRequestV2") {
    log(`<- UpdateLicenseRequestV2 id=${id}`);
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

  // 其它请求：给一个"成功"的通用回包，避免 Hub 卡住
  log(`<- ${type} (unhandled) id=${id}`);
  return {
    messageType: type ? `${type.replace(/Request(V2)?$/, "")}Response${type.endsWith("V2") ? "V2" : ""}` : "Response",
    responseCode: 200,
    responseStatus: "OK",
    id,
  };
}

/** 按 \n 切帧；JSON 里不会出现裸换行，所以这是安全的 */
function makeHandler(onLine, peerName) {
  return (sock) => {
    let buf = ""; // 每连接独立缓冲（之前放在闭包外，多个连接会互相污染）
    log(`[${peerName}] connected`);
    sock.on("data", (chunk) => {
      buf += chunk.toString("utf8");

      // 帧分隔符是 0x0C（Form Feed），不是 \n —— 实测 Hub 与 client 双方都用 \f 收尾。
      let idx;
      while ((idx = buf.indexOf(FRAME_SEP)) >= 0) {
        const line = buf.slice(0, idx).trim();
        buf = buf.slice(idx + FRAME_SEP.length);
        if (!line) continue;
        let req;
        try {
          req = JSON.parse(line);
        } catch {
          log(`[${peerName}] unparsable: ${line.slice(0, 120)}`);
          continue;
        }
        try {
          onLine(sock, req);
        } catch (e) {
          log(`[${peerName}] handler error: ${e && e.stack ? e.stack.split("\n")[0] : e}`);
        }
      }

      // 兜底：没有分隔符时，若整个缓冲已是完整 JSON 也处理掉
      const trimmed = buf.trim();
      if (trimmed) {
        try {
          const whole = JSON.parse(trimmed);
          buf = "";
          onLine(sock, whole);
        } catch {
          // 半包，继续等
        }
      }
    });
    sock.on("error", (e) => log(`[${peerName}] socket error: ${e.message}`));
  };
}

fs.writeFileSync(logPath, "");
console.log(`[fake] log: ${logPath}`);

const apiHandler = makeHandler((sock, req) => {
  const res = respond(req);
  const payload = JSON.stringify(res) + FRAME_SEP;
  log(`[api] >> ${payload.length}B ${payload.slice(0, 120)}`);
  sock.write(payload, (err) => {
    if (err) log(`[api] write error: ${err.message}`);
  });
}, "api");

// Hub 会先试带协议版本后缀的管道，再退回裸名；真 client 自己监听 `<name>-<proto>`。
// 4.x 用 1.19.0，3.x 用 1.17.x / 1.18.x —— 全部占上，一套实现通吃。
const VERSION_SUFFIXES = ["", "-1.19.0", "-1.18.0", "-1.18", "-1.17.4", "-1.17"];

for (const suffix of VERSION_SUFFIXES) {
  const name = `${BASE}${suffix}`;
  const server = net.createServer(apiHandler);
  server.on("error", (e) => log(`[api] listen ${name} failed: ${e.message}`));
  server.listen(`\\\\.\\pipe\\${name}`, () => console.log(`[fake] listening ${name}`));
}

for (const suffix of VERSION_SUFFIXES) {
  const name = `${BASE_NOTIFY}${suffix}`;
  const server = net.createServer((sock) => {
    log(`[notify] connected on ${name}`);
    sock.on("error", () => {});
  });
  server.on("error", (e) => log(`[notify] listen ${name} failed: ${e.message}`));
  server.listen(`\\\\.\\pipe\\${name}`, () => console.log(`[fake] listening ${name}`));
}

console.log("[fake] 现在启动 Unity Hub；它应该显示已授权");
process.on("SIGINT", () => {
  log("[fake] stopping");
  process.exit(0);
});
