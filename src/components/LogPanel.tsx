import { useCallback, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Box, Collapse, IconButton, Tooltip, Typography } from "@mui/material";
import { CaretDown, CaretUp, TerminalWindow, Trash } from "@phosphor-icons/react";
import type { LogEntry } from "../App";

interface Props {
  logs: LogEntry[];
  clearLogs: () => void;
}

const DOT_COLOR: Record<LogEntry["level"], string> = {
  info: "#60a5fa",
  success: "#22c55e",
  warn: "#f59e0b",
  error: "#ef4444",
};

export default function LogPanel({ logs, clearLogs }: Props) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const bodyRef = useRef<HTMLDivElement>(null);
  const atBottomRef = useRef(true);

  const latest = logs.length > 0 ? logs[logs.length - 1] : null;

  const handleScroll = useCallback(() => {
    const el = bodyRef.current;
    if (el) {
      atBottomRef.current = el.scrollHeight - el.scrollTop - el.clientHeight < 8;
    }
  }, []);

  useLayoutEffect(() => {
    const el = bodyRef.current;
    if (expanded && el && atBottomRef.current) {
      el.scrollTop = el.scrollHeight;
    }
  }, [logs, expanded]);

  return (
    <Box
      sx={{
        flexShrink: 0,
        borderTop: 1,
        borderColor: "divider",
        bgcolor: "background.paper",
      }}
    >
      {/* 可折叠状态栏：默认收起为 34px 紧凑底栏，点击展开完整日志抽屉 */}
      <Box
        onClick={() => setExpanded((v) => !v)}
        sx={{
          height: 34,
          px: 1.75,
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 1.5,
          cursor: "pointer",
          userSelect: "none",
          "&:hover": { bgcolor: "action.hover" },
        }}
      >
        <Box sx={{ display: "flex", alignItems: "center", gap: 1, minWidth: 0, flex: 1 }}>
          <Box
            sx={{
              width: 7,
              height: 7,
              borderRadius: "50%",
              bgcolor: latest ? DOT_COLOR[latest.level] : "text.disabled",
              flexShrink: 0,
            }}
          />
          <Typography
            variant="caption"
            color={latest ? "text.primary" : "text.secondary"}
            noWrap
            sx={{ flex: 1, minWidth: 0 }}
          >
            {latest ? latest.message : t("log.ready")}
          </Typography>
        </Box>

        <Box sx={{ display: "flex", alignItems: "center", gap: 0.75, flexShrink: 0 }}>
          {expanded && logs.length > 0 && (
            <Tooltip title={t("log.clear")}>
              <IconButton
                size="small"
                onClick={(e) => {
                  e.stopPropagation();
                  clearLogs();
                }}
                sx={{ p: 0.4, color: "text.secondary" }}
              >
                <Trash size={14} />
              </IconButton>
            </Tooltip>
          )}
          <Box sx={{ display: "inline-flex", alignItems: "center", gap: 0.5, color: "text.secondary" }}>
            <TerminalWindow size={14} />
            <Typography variant="caption" sx={{ fontWeight: 500 }}>
              {t("log.title")}
              {logs.length > 0 ? ` (${logs.length})` : ""}
            </Typography>
            {expanded ? <CaretDown size={13} /> : <CaretUp size={13} />}
          </Box>
        </Box>
      </Box>

      <Collapse in={expanded}>
        <Box
          ref={bodyRef}
          onScroll={handleScroll}
          sx={{
            maxHeight: 136,
            overflowY: "auto",
            borderTop: 1,
            borderColor: "divider",
            px: 1.75,
            py: 1,
            bgcolor: "background.default",
            fontFamily: 'ui-monospace, "SF Mono", "Cascadia Code", Consolas, monospace',
            fontSize: 11.5,
            userSelect: "text",
          }}
        >
          {logs.length === 0 ? (
            <Typography variant="caption" color="text.disabled">
              {t("log.empty")}
            </Typography>
          ) : (
            logs.map((log, i) => (
              <Box
                key={i}
                sx={{
                  display: "flex",
                  alignItems: "flex-start",
                  gap: 1,
                  py: 0.35,
                  lineHeight: 1.45,
                }}
              >
                <Typography
                  component="span"
                  sx={{ fontSize: 11, color: "text.disabled", flexShrink: 0, fontFamily: "inherit" }}
                >
                  {log.time}
                </Typography>
                <Box
                  component="span"
                  sx={{
                    width: 6,
                    height: 6,
                    borderRadius: "50%",
                    bgcolor: DOT_COLOR[log.level],
                    mt: "6px",
                    flexShrink: 0,
                  }}
                />
                <Typography
                  component="span"
                  sx={{
                    fontSize: 11.5,
                    color: log.level === "error" ? "error.main" : "text.primary",
                    wordBreak: "break-word",
                    fontFamily: "inherit",
                  }}
                >
                  {log.message}
                </Typography>
              </Box>
            ))
          )}
        </Box>
      </Collapse>
    </Box>
  );
}
