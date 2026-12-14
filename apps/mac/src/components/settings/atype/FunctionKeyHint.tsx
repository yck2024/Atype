import React from "react";
import { useTranslation } from "react-i18next";
import { type } from "@tauri-apps/plugin-os";
import { useSettings } from "../../../hooks/useSettings";

/** Shown while a shortcut is on a bare F1/F2, which macOS maps to brightness. */
export const FunctionKeyHint: React.FC<{ shortcutId: string }> = ({
  shortcutId,
}) => {
  const { t } = useTranslation();
  const { getSetting } = useSettings();
  const binding = getSetting("bindings")?.[shortcutId]?.current_binding;

  if (type() !== "macos" || (binding !== "f1" && binding !== "f2")) return null;

  return (
    <p className="px-4 pb-2 -mt-1 text-xs text-mid-gray">
      {t("settings.atype.functionKeyHint", { key: binding.toUpperCase() })}
    </p>
  );
};
