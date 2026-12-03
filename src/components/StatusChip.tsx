import { Box, Typography } from "@mui/material";
import { useTranslation } from "react-i18next";

interface StatusStyle {
  key: string;
  dot: string;
  bg: string;
  fg: string;
  pulse?: boolean;
}

const STATUS_MAP: Record<string, StatusStyle> = {
  running: {
    key: "status.running",
    dot: "#22c55e",
    bg: "rgba(34, 197, 94, 0.14)",
    fg: "#22c55e",
    pulse: true,
  },
  elevated: {
    key: "status.elevated",
    dot: "#ef4444",
    bg: "rgba(239, 68, 68, 0.14)",
    fg: "#ef4444",
  },
  stopped: {
    key: "status.stopped",
    dot: "#f59e0b",
    bg: "rgba(245, 158, 11, 0.14)",
    fg: "#f59e0b",
  },
  not_installed: {
    key: "status.not_installed",
    dot: "#94a3b8",
    bg: "rgba(148, 163, 184, 0.14)",
    fg: "#94a3b8",
  },
  unsupported: {
    key: "status.unsupported",
    dot: "#94a3b8",
    bg: "rgba(148, 163, 184, 0.14)",
    fg: "#94a3b8",
  },
};

interface Props {
  status: string;
}

export default function StatusChip({ status }: Props) {
  const { t } = useTranslation();
  const entry = STATUS_MAP[status] ?? STATUS_MAP.not_installed;

  return (
    <Box
      component="span"
      sx={{
        display: "inline-flex",
        alignItems: "center",
        gap: 0.75,
        px: 1.1,
        py: 0.3,
        borderRadius: 99,
        bgcolor: entry.bg,
        color: entry.fg,
        lineHeight: 1,
      }}
    >
      <Box
        component="span"
        className={entry.pulse ? "status-dot-pulse" : undefined}
        sx={{
          width: 6,
          height: 6,
          borderRadius: "50%",
          bgcolor: entry.dot,
          flexShrink: 0,
        }}
      />
      <Typography component="span" sx={{ fontSize: 11.5, fontWeight: 600, color: "inherit" }}>
        {t(entry.key)}
      </Typography>
    </Box>
  );
}
