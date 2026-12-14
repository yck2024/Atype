import React, { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { commands } from "@/bindings";
import { ToggleSwitch } from "../../ui/ToggleSwitch";

interface LivePreviewToggleProps {
  descriptionMode?: "inline" | "tooltip";
  grouped?: boolean;
}

const errorText = (error: unknown) =>
  error instanceof Error ? error.message : String(error);

/** Atype: words on the Live recording card while recording (`atype.json`). */
export const LivePreviewToggle: React.FC<LivePreviewToggleProps> = ({
  descriptionMode = "tooltip",
  grouped = false,
}) => {
  const { t } = useTranslation();
  const [enabled, setEnabled] = useState<boolean | null>(null);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    let active = true;
    commands
      .getLivePreview()
      .then((result) => {
        if (!active) return;
        if (result.status === "ok") setEnabled(result.data);
        else console.error("Failed to load live preview:", result.error);
      })
      .catch((error) => console.error("Failed to load live preview:", error));
    return () => {
      active = false;
    };
  }, []);

  const change = async (next: boolean) => {
    const previous = enabled;
    setEnabled(next);
    setSaving(true);
    try {
      const result = await commands.setLivePreview(next);
      if (result.status === "ok") {
        setEnabled(result.data);
      } else {
        setEnabled(previous);
        toast.error(t("settings.atype.errors.save", { error: result.error }));
      }
    } catch (error) {
      setEnabled(previous);
      toast.error(t("settings.atype.errors.save", { error: errorText(error) }));
    } finally {
      setSaving(false);
    }
  };

  if (enabled === null) return null;

  return (
    <ToggleSwitch
      checked={enabled}
      onChange={change}
      isUpdating={saving}
      label={t("settings.advanced.overlay.livePreview.title")}
      description={t("settings.advanced.overlay.livePreview.description")}
      descriptionMode={descriptionMode}
      grouped={grouped}
    />
  );
};
