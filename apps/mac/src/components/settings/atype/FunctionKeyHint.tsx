import React from "react";
import { useTranslation } from "react-i18next";
import { type } from "@tauri-apps/plugin-os";
import { useSettings } from "../../../hooks/useSettings";

/** Shown while a shortcut is on F1/F2 without fn (e.g. F2, Shift+F2), which
 * macOS maps to brightness. */
export const FunctionKeyHint: React.FC<{ shortcutId: string }> = ({
  shortcutId,
}) => {
  const { t } = useTranslation();
  const { getSetting } = useSettings();
  const binding = getSetting("bindings")?.[shortcutId]?.current_binding;

  const parts = binding?.split("+").map((part) => part.trim()) ?? [];
  const key = parts[parts.length - 1]?.toLowerCase();
  if (
    type() !== "macos" ||
    (key !== "f1" && key !== "f2") ||
    parts.some((part) => part.toLowerCase() === "fn")
  )
    return null;
  const label = parts
    .map((part) => part.charAt(0).toUpperCase() + part.slice(1))
    .join("+");

  return (
    <p className="px-4 pb-2 -mt-1 text-xs text-mid-gray">
      {t("settings.atype.functionKeyHint", { key: label })}
    </p>
  );
};
