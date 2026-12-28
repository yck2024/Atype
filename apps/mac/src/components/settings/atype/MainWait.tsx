import React, { useEffect, useState } from "react";
import { Minus, Plus } from "lucide-react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { commands } from "@/bindings";
import { Input } from "../../ui/Input";
import { SettingContainer } from "../../ui/SettingContainer";
import { Segmented } from "./history/Segmented";

// The range `set_llm_main_wait` keeps to (`atype::fallback`).
const MIN_SECONDS = 2;
const MAX_SECONDS = 30;
/** Where choosing a number starts. */
const FIRST_SECONDS = 8;

const StepButton: React.FC<React.ButtonHTMLAttributes<HTMLButtonElement>> = ({
  children,
  ...props
}) => (
  <button
    type="button"
    className="flex h-8 w-8 items-center justify-center rounded-md border border-mid-gray/80 bg-mid-gray/10 cursor-pointer hover:bg-logo-primary/10 hover:border-logo-primary focus-visible:outline focus-visible:outline-logo-primary disabled:cursor-not-allowed disabled:opacity-40"
    {...props}
  >
    {children}
  </button>
);

/** Atype: how long to wait for the main model before the fallback. */
export const MainWaitRow: React.FC = () => {
  const { t } = useTranslation();
  // Seconds, `null` = automatic; `undefined` until loaded.
  const [wait, setWait] = useState<number | null>();
  // What is being typed, until Enter or leaving the field.
  const [draft, setDraft] = useState<string>();

  useEffect(() => {
    let active = true;
    commands
      .getLlmMainWait()
      .then((result) => {
        if (!active) return;
        if (result.status === "ok") setWait(result.data);
        else console.error("Failed to load the main wait:", result.error);
      })
      .catch((error) => console.error("Failed to load the main wait:", error));
    return () => {
      active = false;
    };
  }, []);

  if (wait === undefined) return null;

  const save = async (next: number | null) => {
    setDraft(undefined);
    if (next === wait) return;
    const fail = (error: string) => {
      setWait(wait);
      toast.error(t("settings.atype.errors.save", { error }));
    };
    setWait(next);
    try {
      const result = await commands.setLlmMainWait(next);
      if (result.status === "error") fail(result.error);
    } catch (error) {
      fail(error instanceof Error ? error.message : String(error));
    }
  };

  const clamp = (seconds: number) =>
    Math.min(MAX_SECONDS, Math.max(MIN_SECONDS, Math.round(seconds)));
  // What the field says; an emptied or unreadable one keeps the number it had.
  const shown = () => {
    const typed = draft?.trim() ? Number(draft) : NaN;
    return Number.isFinite(typed) ? clamp(typed) : wait;
  };
  const commit = () => {
    if (draft !== undefined) void save(shown());
  };
  const step = (by: number) => void save(clamp((shown() ?? 0) + by));

  return (
    <SettingContainer
      title={t("settings.postProcessing.fallback.mainWait.title")}
      description={t("settings.postProcessing.fallback.mainWait.description")}
      descriptionMode="inline"
      layout="stacked"
      grouped={true}
    >
      <div className="flex min-h-8 flex-wrap items-center gap-3">
        <Segmented
          label={t("settings.postProcessing.fallback.mainWait.title")}
          value={wait === null ? "auto" : "seconds"}
          onChange={(mode) => void save(mode === "auto" ? null : FIRST_SECONDS)}
          options={[
            {
              value: "auto",
              label: t("settings.postProcessing.fallback.mainWait.automatic"),
            },
            {
              value: "seconds",
              label: t("settings.postProcessing.fallback.mainWait.custom"),
            },
          ]}
        />
        {wait !== null && (
          <div className="flex items-center gap-1.5">
            <StepButton
              aria-label={t("settings.postProcessing.fallback.mainWait.less")}
              disabled={wait <= MIN_SECONDS}
              onClick={() => step(-1)}
            >
              <Minus className="h-4 w-4" aria-hidden />
            </StepButton>
            <Input
              type="text"
              inputMode="numeric"
              variant="compact"
              aria-label={t("settings.postProcessing.fallback.mainWait.input")}
              value={draft ?? String(wait)}
              onChange={(event) => setDraft(event.target.value)}
              onFocus={(event) => event.target.select()}
              // WebKit would drop that selection when the click is released,
              // and typing would add to the old number.
              onMouseUp={(event) => event.preventDefault()}
              onBlur={commit}
              onKeyDown={(event) => {
                if (event.key === "Enter") commit();
                else if (event.key === "Escape") setDraft(undefined);
                else if (event.key === "ArrowUp") {
                  event.preventDefault();
                  step(1);
                } else if (event.key === "ArrowDown") {
                  event.preventDefault();
                  step(-1);
                }
              }}
              className="w-14 !text-center tabular-nums"
            />
            <StepButton
              aria-label={t("settings.postProcessing.fallback.mainWait.more")}
              disabled={wait >= MAX_SECONDS}
              onClick={() => step(1)}
            >
              <Plus className="h-4 w-4" aria-hidden />
            </StepButton>
            <span className="text-sm">
              {t("settings.postProcessing.fallback.mainWait.unit", {
                min: MIN_SECONDS,
                max: MAX_SECONDS,
              })}
            </span>
          </div>
        )}
      </div>
    </SettingContainer>
  );
};
