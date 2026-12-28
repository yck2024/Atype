import type { TFunction } from "i18next";
import type { ErrorKind, LlmAttempt } from "@/bindings";
import { useSettingsStore } from "@/stores/settingsStore";
import { seconds, type LlmStatus } from "./llmStatus";

const APPLE_INTELLIGENCE = "apple_intelligence";

/** The provider's name, as the AI settings page shows it. */
export const useProviderLabel = () => {
  const providers = useSettingsStore(
    (state) => state.settings?.post_process_providers,
  );
  return (id: string) => providers?.find((p) => p.id === id)?.label ?? id;
};

/** Apple Intelligence's "model" is a setting, not a name worth showing. */
export const modelName = (providerId: string, model: string): string =>
  providerId === APPLE_INTELLIGENCE ? "Apple Intelligence" : model;

/** A failure in plain words, for the steps and the most common reason. */
export const reason = (
  t: TFunction,
  error: ErrorKind,
  status: number | null,
): string =>
  t(`settings.history.ai.error.${error}`, { status: status ?? "" }).trim();

/** Why the fallback answered instead of the main model. */
const mainReason = (t: TFunction, main: LlmAttempt | null): string =>
  t(`settings.history.ai.mainReason.${main?.error ?? "askedFirst"}`, {
    status: main?.http_status ?? "",
    seconds: seconds(main?.duration_ms ?? 0),
  });

/** The one line under an entry's text. */
export const statusText = (
  t: TFunction,
  status: LlmStatus,
  redone: boolean,
): string => {
  const key = "settings.history.ai.status";
  if (
    status.kind === "failed" ||
    status.kind === "notSetUp" ||
    status.kind === "empty"
  ) {
    return t(`${key}.${status.kind}${redone ? "Redone" : ""}`);
  }
  const { attempt } = status;
  return t(`${key}.${status.kind}`, {
    model: modelName(attempt.provider_id, attempt.model),
    seconds: seconds(attempt.duration_ms),
    why: status.kind === "fallback" ? mainReason(t, status.main) : "",
  });
};
