import React, { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import {
  commands,
  events,
  type LlmThinking,
  type Role,
  type Thinking,
} from "@/bindings";
import { SettingContainer } from "../../ui/SettingContainer";
import { Segmented } from "./history/Segmented";

/** Atype: how much the main or fallback model thinks before it answers. */
export const LlmThinkingRow: React.FC<{
  role: Role;
  /** Changes with the provider, model or address this is about. */
  watch: string;
}> = ({ role, watch }) => {
  const { t } = useTranslation();
  // `null` = this model has no control; `undefined` until loaded.
  const [thinking, setThinking] = useState<LlmThinking | null>();
  const [reloads, setReloads] = useState(0);
  const reload = useCallback(() => setReloads((count) => count + 1), []);

  useEffect(() => {
    let active = true;
    commands
      .getLlmThinking(role)
      .then((result) => {
        if (!active) return;
        if (result.status === "ok") setThinking(result.data);
        else console.error("Failed to load the thinking level:", result.error);
      })
      .catch((error) =>
        console.error("Failed to load the thinking level:", error),
      );
    return () => {
      active = false;
    };
  }, [role, watch, reloads]);

  // A refusal is learnt while dictating: look again after a dictation and when
  // the window comes back.
  useEffect(() => {
    window.addEventListener("focus", reload);
    const unlisten = events.historyUpdatePayload.listen(({ payload }) => {
      if (payload.action === "added" || payload.action === "updated") reload();
    });
    return () => {
      window.removeEventListener("focus", reload);
      void unlisten.then((stop) => stop());
    };
  }, [reload]);

  if (!thinking) return null;

  const save = async (level: Thinking) => {
    const fail = (error: string) =>
      toast.error(t("settings.atype.errors.save", { error }));
    setThinking({ ...thinking, level, refused: false });
    try {
      const result = await commands.setLlmThinking(
        role,
        thinking.provider_id,
        level,
      );
      if (result.status === "error") fail(result.error);
    } catch (error) {
      fail(error instanceof Error ? error.message : String(error));
    }
    reload();
  };

  const title = t(
    role === "main"
      ? "settings.postProcessing.thinking.title"
      : "settings.postProcessing.thinking.fallbackTitle",
  );

  return (
    <SettingContainer
      title={title}
      description={t("settings.postProcessing.thinking.description")}
      descriptionMode="inline"
      layout="stacked"
      grouped={true}
    >
      <div className="flex min-h-8 flex-col items-start justify-center gap-1">
        <Segmented
          label={title}
          value={thinking.level}
          onChange={(level) => void save(level)}
          options={thinking.levels.map((level) => ({
            value: level,
            label: t(`settings.postProcessing.thinking.levels.${level}`),
          }))}
        />
        {thinking.refused && (
          <p role="status" className="text-xs text-warning">
            {t("settings.postProcessing.thinking.refused")}
          </p>
        )}
      </div>
    </SettingContainer>
  );
};
