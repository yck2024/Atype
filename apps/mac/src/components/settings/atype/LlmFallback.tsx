import React, { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { RefreshCcw } from "lucide-react";
import { toast } from "sonner";
import { listen } from "@tauri-apps/api/event";
import { commands, type LlmFallback } from "@/bindings";
import { useSettings } from "../../../hooks/useSettings";
import { Button } from "../../ui/Button";
import { ResetButton } from "../../ui/ResetButton";
import { SettingContainer } from "../../ui/SettingContainer";
import { ModelSelect } from "../PostProcessingSettingsApi/ModelSelect";
import { ProviderSelect } from "../PostProcessingSettingsApi/ProviderSelect";

const NONE = "none";
// Its call cannot be interrupted, so it cannot keep to the time budget.
const APPLE_PROVIDER_ID = "apple_intelligence";

const errorText = (error: unknown) =>
  error instanceof Error ? error.message : String(error);

/** Atype: second model for the LLM step when the first fails (`atype.json`). */
export const LlmFallbackRows: React.FC = () => {
  const { t } = useTranslation();
  const {
    settings,
    isUpdating,
    fetchPostProcessModels,
    postProcessModelOptions,
  } = useSettings();
  // `undefined` until loaded.
  const [fallback, setFallback] = useState<LlmFallback | null>();
  const [saving, setSaving] = useState(false);
  // The fallback model while it is asked before the main one.
  const [inUse, setInUse] = useState<string | null>(null);
  const mainProvider = settings?.post_process_provider_id;
  const mainModel = settings?.post_process_models?.[mainProvider ?? ""];

  useEffect(() => {
    let active = true;
    const refresh = () =>
      void commands.getLlmOrder().then((model) => {
        if (active) setInUse(model);
      });
    refresh();
    // It ends with the day, so look again when the window comes back.
    window.addEventListener("focus", refresh);
    const unlisten = listen<string | null>("atype-llm-order", (event) =>
      setInUse(event.payload ?? null),
    );
    return () => {
      active = false;
      window.removeEventListener("focus", refresh);
      void unlisten.then((stop) => stop());
    };
  }, [mainProvider, mainModel]);

  useEffect(() => {
    let active = true;
    commands
      .getLlmFallback()
      .then((result) => {
        if (!active) return;
        if (result.status === "ok") setFallback(result.data);
        else console.error("Failed to load the LLM fallback:", result.error);
      })
      .catch((error) =>
        console.error("Failed to load the LLM fallback:", error),
      );
    return () => {
      active = false;
    };
  }, []);

  const providerOptions = useMemo(
    () => [
      { value: NONE, label: t("settings.postProcessing.fallback.none") },
      ...(settings?.post_process_providers ?? [])
        .filter((provider) => provider.id !== APPLE_PROVIDER_ID)
        .map((provider) => ({ value: provider.id, label: provider.label })),
    ],
    [settings?.post_process_providers, t],
  );

  if (fallback === undefined) return null;

  const save = async (next: LlmFallback | null) => {
    const previous = fallback;
    const fail = (error: string) => {
      setFallback(previous);
      toast.error(t("settings.atype.errors.save", { error }));
    };
    setFallback(next);
    setSaving(true);
    try {
      const result = await commands.setLlmFallback(next);
      if (result.status === "ok") setFallback(result.data);
      else fail(result.error);
    } catch (error) {
      fail(errorText(error));
    } finally {
      setSaving(false);
    }
  };

  const selectProvider = (id: string) => {
    if (id === (fallback?.provider_id ?? NONE)) return;
    if (id === NONE) {
      void save(null);
      return;
    }
    void save({ provider_id: id, model: "" });
    if (!postProcessModelOptions[id]?.length) void fetchPostProcessModels(id);
  };

  const selectModel = (model: string) => {
    if (fallback) void save({ ...fallback, model: model.trim() });
  };

  const isFetching =
    !!fallback &&
    isUpdating(`post_process_models_fetch:${fallback.provider_id}`);
  const modelOptions = fallback
    ? [
        ...new Set([
          ...(postProcessModelOptions[fallback.provider_id] ?? []),
          fallback.model,
        ]),
      ]
        .filter(Boolean)
        .map((model) => ({ value: model, label: model }))
    : [];

  return (
    <>
      <SettingContainer
        title={t("settings.postProcessing.fallback.title")}
        description={t("settings.postProcessing.fallback.description")}
        descriptionMode="inline"
        layout="horizontal"
        grouped={true}
      >
        <ProviderSelect
          options={providerOptions}
          value={fallback?.provider_id ?? NONE}
          onChange={selectProvider}
          disabled={saving}
        />
      </SettingContainer>

      {inUse && (
        <SettingContainer
          title={t("settings.postProcessing.fallback.inUse")}
          description={t("settings.postProcessing.fallback.inUseDescription", {
            model: inUse,
          })}
          descriptionMode="inline"
          layout="horizontal"
          grouped={true}
        >
          <Button
            variant="secondary"
            onClick={() => void commands.switchToMainLlm()}
          >
            {t("overlay.llm.useMain")}
          </Button>
        </SettingContainer>
      )}

      {fallback && (
        <SettingContainer
          title={t("settings.postProcessing.fallback.model")}
          description={t("settings.postProcessing.fallback.modelDescription")}
          descriptionMode="tooltip"
          layout="stacked"
          grouped={true}
        >
          <div className="flex items-center gap-2">
            <ModelSelect
              value={fallback.model}
              options={modelOptions}
              disabled={saving}
              isLoading={isFetching}
              placeholder={t(
                modelOptions.length > 0
                  ? "settings.postProcessing.api.model.placeholderWithOptions"
                  : "settings.postProcessing.api.model.placeholderNoOptions",
              )}
              onSelect={selectModel}
              onCreate={selectModel}
              onBlur={() => {}}
              className="flex-1 min-w-[380px]"
            />
            <ResetButton
              onClick={() => void fetchPostProcessModels(fallback.provider_id)}
              disabled={isFetching}
              ariaLabel={t("settings.postProcessing.api.model.refreshModels")}
              className="flex h-10 w-10 items-center justify-center"
            >
              <RefreshCcw
                className={`h-4 w-4 ${isFetching ? "animate-spin" : ""}`}
              />
            </ResetButton>
          </div>
        </SettingContainer>
      )}
    </>
  );
};
