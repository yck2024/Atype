import React, { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { RefreshCcw } from "lucide-react";
import { toast } from "sonner";
import { commands, type LlmFallback } from "@/bindings";
import { useSettings } from "../../../hooks/useSettings";
import { ResetButton } from "../../ui/ResetButton";
import { SettingContainer } from "../../ui/SettingContainer";
import { ApiKeyField } from "../PostProcessingSettingsApi/ApiKeyField";
import { BaseUrlField } from "../PostProcessingSettingsApi/BaseUrlField";
import { ModelSelect } from "../PostProcessingSettingsApi/ModelSelect";
import { ProviderSelect } from "../PostProcessingSettingsApi/ProviderSelect";
import { MainSlowRow } from "./MainSlow";
import { MainWaitRow } from "./MainWait";
import { RequestFields } from "./RequestFields";

const NONE = "none";
// Its call cannot be interrupted, so it cannot keep to the time budget.
const APPLE_PROVIDER_ID = "apple_intelligence";

type EndpointField = "baseUrl" | "apiKey";
type Endpoint = { provider: string } & Record<EndpointField, string>;

const errorText = (error: unknown) =>
  error instanceof Error ? error.message : String(error);

/** Atype: second model for the LLM step when the first fails (`atype.json`). */
export const LlmFallbackRows: React.FC = () => {
  const { t } = useTranslation();
  const { settings, postProcessModelOptions } = useSettings();
  // `undefined` until loaded.
  const [fallback, setFallback] = useState<LlmFallback | null>();
  const [saving, setSaving] = useState(false);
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

  // The fallback's own address and key for its provider, once loaded.
  const [endpoint, setEndpoint] = useState<Endpoint>();
  const [savingField, setSavingField] = useState<EndpointField>();
  const provider = fallback?.provider_id;
  useEffect(() => {
    if (!provider) return;
    let active = true;
    Promise.all([
      commands.getLlmFallbackBaseUrl(provider),
      commands.getLlmFallbackApiKey(provider),
    ])
      .then(([baseUrl, apiKey]) => {
        if (!active) return;
        if (baseUrl.status === "ok" && apiKey.status === "ok")
          setEndpoint({
            provider,
            baseUrl: baseUrl.data,
            apiKey: apiKey.data,
          });
        else console.error("Failed to load the fallback address or key");
      })
      .catch((error) =>
        console.error("Failed to load the fallback address or key:", error),
      );
    return () => {
      active = false;
    };
  }, [provider]);

  // Model lists asked for the fallback. They stay here: its key may offer
  // other models than the one the main model uses.
  const [models, setModels] = useState<Record<string, string[] | undefined>>(
    {},
  );
  const [fetching, setFetching] = useState<string>();
  const [ownEdits, setOwnEdits] = useState(0);
  const listKey = (id: string) =>
    JSON.stringify([
      id,
      settings?.post_process_providers?.find((p) => p.id === id)?.base_url,
      settings?.post_process_api_keys?.[id],
      ownEdits,
    ]);
  const fetchModels = async (id: string) => {
    const key = listKey(id);
    setFetching(id);
    try {
      const result = await commands.fetchLlmFallbackModels(id);
      if (result.status === "ok")
        setModels((all) => ({ ...all, [key]: result.data }));
      else console.error("Failed to fetch models:", result.error);
    } catch (error) {
      console.error("Failed to fetch models:", error);
    } finally {
      setFetching(undefined);
    }
  };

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
    void fetchModels(id);
  };

  const selectModel = (model: string) => {
    if (fallback) void save({ ...fallback, model: model.trim() });
  };

  const own = endpoint?.provider === provider ? endpoint : undefined;
  const saveField = async (field: EndpointField, value: string) => {
    if (!own || value === own[field]) return;
    const { provider, [field]: previous } = own;
    const set = (next: string) =>
      setEndpoint((current) =>
        current?.provider === provider
          ? { ...current, [field]: next }
          : current,
      );
    const fail = (error: string) => {
      set(previous);
      toast.error(t("settings.atype.errors.save", { error }));
    };
    set(value);
    setOwnEdits((count) => count + 1);
    setSavingField(field);
    try {
      const result = await (field === "apiKey"
        ? commands.setLlmFallbackApiKey(provider, value)
        : commands.setLlmFallbackBaseUrl(provider, value));
      if (result.status === "error") fail(result.error);
    } catch (error) {
      fail(errorText(error));
    } finally {
      setSavingField(undefined);
    }
  };

  const isFetching = !!fallback && fetching === fallback.provider_id;
  const isCliProxy = provider === "cliproxy";
  const definition = settings?.post_process_providers?.find(
    (p) => p.id === provider,
  );
  const canEditBaseUrl =
    definition?.allow_base_url_edit || provider === "custom";
  // With neither of its own the fallback offers what the main model's list does.
  const isShared = own?.baseUrl === "" && own.apiKey === "";
  const listed =
    provider &&
    (models[listKey(provider)] ??
      (isShared ? postProcessModelOptions[provider] : undefined));
  const modelOptions = fallback
    ? [...new Set([...(listed || []), fallback.model])]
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

      {fallback && canEditBaseUrl && (
        <SettingContainer
          title={t("settings.postProcessing.fallback.baseUrl")}
          description={t("settings.postProcessing.fallback.baseUrlDescription")}
          descriptionMode="tooltip"
          layout="horizontal"
          grouped={true}
        >
          <div className="flex items-center gap-2">
            <BaseUrlField
              // A half-typed address never moves to another provider.
              key={fallback.provider_id}
              value={own?.baseUrl ?? ""}
              onBlur={(value) => void saveField("baseUrl", value.trim())}
              placeholder={t(
                "settings.postProcessing.fallback.baseUrlPlaceholder",
              )}
              disabled={!own || savingField === "baseUrl"}
            />
          </div>
        </SettingContainer>
      )}

      {fallback && (
        <SettingContainer
          title={t(
            isCliProxy
              ? "settings.postProcessing.fallback.apiKeyCliProxy"
              : "settings.postProcessing.fallback.apiKey",
          )}
          description={t("settings.postProcessing.fallback.apiKeyDescription")}
          descriptionMode="tooltip"
          layout="horizontal"
          grouped={true}
        >
          <div className="flex items-center gap-2">
            <ApiKeyField
              // A half-typed key never moves to another provider.
              key={fallback.provider_id}
              value={own?.apiKey ?? ""}
              onBlur={(value) => void saveField("apiKey", value.trim())}
              placeholder={t(
                own?.baseUrl && canEditBaseUrl
                  ? "settings.postProcessing.fallback.apiKeyPlaceholderOwnUrl"
                  : "settings.postProcessing.fallback.apiKeyPlaceholder",
              )}
              disabled={!own || savingField === "apiKey"}
              className="min-w-[320px]"
            />
          </div>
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
              onClick={() => void fetchModels(fallback.provider_id)}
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

      {fallback && (
        <RequestFields
          key={`fallback:${fallback.provider_id}`}
          role="fallback"
          providerId={fallback.provider_id}
          watch={`${fallback.model}|${own?.baseUrl}|${definition?.base_url}`}
        />
      )}

      {/* Without a model the fallback is off, and so are these two. */}
      {fallback?.model && (
        <>
          <MainWaitRow />
          <MainSlowRow />
        </>
      )}
    </>
  );
};
