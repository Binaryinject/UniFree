import { useTranslation } from "react-i18next";
import { Box, Typography, Link, Paper } from "@mui/material";
import { ShieldCheck } from "@phosphor-icons/react";
import { invoke } from "@tauri-apps/api/core";
import version from "../../version.json";

export default function AboutTab() {
  const { t } = useTranslation();

  const openUrl = (url: string) => {
    invoke("open_browser", { url }).catch(console.error);
  };

  return (
    <Box className="tab-content">
      <Paper variant="outlined" sx={{ p: 3, textAlign: "center" }}>
        <Box
          sx={{
            width: 48,
            height: 48,
            borderRadius: 3,
            mx: "auto",
            mb: 1.5,
            display: "flex",
            alignItems: "center",
            justifyContent: "center",
            bgcolor: "rgba(59, 130, 246, 0.12)",
            color: "primary.main",
          }}
        >
          <ShieldCheck size={28} weight="duotone" />
        </Box>
        <Typography variant="h6" fontWeight={600}>
          UniFree v{version.version}
        </Typography>
        <Typography variant="body2" color="text.secondary" sx={{ mt: 0.5 }}>
          {t("about.description")}
        </Typography>
        <Box sx={{ mt: 2, display: "flex", flexDirection: "column", gap: 0.5, alignItems: "center" }}>
          <Typography variant="caption" color="text.secondary">
            {t("about.author")}: BinaryInject
          </Typography>
          <Link
            component="button"
            variant="body2"
            underline="hover"
            onClick={() => openUrl("https://github.com/Binaryinject/UniFree")}
          >
            {t("about.github")}
          </Link>
        </Box>
      </Paper>
    </Box>
  );
}
