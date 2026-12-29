import type { TFunction } from "i18next";
import type { ErrorKind, LlmAttempt } from "@/bindings";
import { useSettingsStore } from "@/stores/settingsStore";
import { fieldsRefused, seconds, type LlmStatus } from "./llmStatus";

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

/** A `reason` that means the answer stopped at the length limit. */
export const CUT_OFF = "length";

/** A 4xx is the endpoint refusing the request, not a server that is broken. */
const isRefusal = (status: number | null): status is number =>
  status !== null && status >= 400 && status < 500;

/** A failure in plain words, for the steps and the most common reason. */
export const reason = (
  t: TFunction,
  error: ErrorKind,
  status: number | null,
  detail?: string | null,
): string => {
  const key = "settings.history.ai";
  if (error === "unusable" && detail === CUT_OFF) return t(`${key}.cutOff`);
  if (error === "http" && isRefusal(status)) {
    const why = [401, 403, 404, 429].includes(status)
      ? `: ${t(`${key}.refusedWhy.${status}`)}`
      : "";
    return `${t(`${key}.error.refused`, { status })}${why}`;
  }
  return t(`${key}.error.${error}`, { status: status ?? "" }).trim();
};

/** Why the fallback answered instead of the main model. */
const mainReason = (t: TFunction, main: LlmAttempt | null): string => {
  let kind: string = main?.error ?? "askedFirst";
  if (kind === "unusable" && main?.reason === CUT_OFF) kind = "cutOff";
  if (kind === "http" && isRefusal(main?.http_status ?? null)) kind = "refused";
  return t(`settings.history.ai.mainReason.${kind}`, {
    status: main?.http_status ?? "",
    seconds: seconds(main?.duration_ms ?? 0),
  });
};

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
  const line = t(`${key}.${status.kind}`, {
    model: modelName(attempt.provider_id, attempt.model),
    seconds: seconds(attempt.duration_ms),
    why: status.kind === "fallback" ? mainReason(t, status.main) : "",
  });
  return fieldsRefused(status)
    ? `${line} · ${t("settings.history.ai.withoutFields")}`
    : line;
};
