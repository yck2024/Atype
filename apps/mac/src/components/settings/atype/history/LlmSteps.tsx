import React from "react";
import { Check, Minus, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { HistoryEntry, LlmAttempt } from "@/bindings";
import { formatDateTime } from "@/utils/dateFormat";
import { CUT_OFF, modelName, reason, useProviderLabel } from "./labels";
import { entryCalls, seconds } from "./llmStatus";

const Step: React.FC<{ attempt: LlmAttempt; number: number }> = ({
  attempt,
  number,
}) => {
  const { t } = useTranslation();
  const providerLabel = useProviderLabel();
  const { error } = attempt;
  const skipped = error === "not_set_up" || error === "cancelled";
  const Icon = error === null ? Check : skipped ? Minus : X;
  const colour =
    error === null
      ? "text-logo-primary"
      : skipped
        ? "text-mid-gray"
        : "text-error";
  const model = modelName(attempt.provider_id, attempt.model);
  const provider = providerLabel(attempt.provider_id);
  // The server's codes and the user's own names; never its words.
  const detail = attempt.reason === CUT_OFF ? null : attempt.reason;

  return (
    <li className="flex gap-2">
      <span className="w-3 shrink-0 text-mid-gray tabular-nums">{number}</span>
      <div className="min-w-0 flex-1">
        <p className="break-all">
          <span className="font-medium">
            {t(`settings.history.ai.role.${attempt.role}`)}
          </span>
          {model && (
            <>
              <span className="text-mid-gray">{" · "}</span>
              {model}
            </>
          )}
          {provider !== model && (
            <span className="text-mid-gray">{` (${provider})`}</span>
          )}
        </p>
        <p className="flex flex-wrap items-center gap-x-2">
          <span className="flex items-center gap-1">
            <Icon className={`h-3.5 w-3.5 shrink-0 ${colour}`} aria-hidden />
            {error === null
              ? t("settings.history.ai.answeredStep")
              : reason(t, error, attempt.http_status, attempt.reason)}
          </span>
          {error !== "not_set_up" && (
            <span className="text-mid-gray tabular-nums">
              {t("settings.history.ai.took", {
                seconds: seconds(attempt.duration_ms),
                limit: seconds(attempt.limit_ms),
              })}
            </span>
          )}
        </p>
        {attempt.fields_refused !== null ? (
          <p className="break-words text-warning">
            {t("settings.history.ai.fieldsRefused", {
              status: attempt.fields_refused,
            })}
            {detail && ` · ${detail}`}
          </p>
        ) : (
          detail && <p className="break-words text-mid-gray">{detail}</p>
        )}
      </div>
    </li>
  );
};

/** Every model tried for an entry, in order. */
export const LlmSteps: React.FC<{ entry: HistoryEntry }> = ({ entry }) => {
  const { t, i18n } = useTranslation();
  const calls = entryCalls(entry);

  return (
    <div className="space-y-3 text-xs">
      {calls.map(({ id, attempts }) => {
        const [first] = attempts;
        const sent = attempts.some((a) => a.error !== "not_set_up");
        const current = id === entry.llm_call_id;
        return (
          <div
            key={id}
            className="rounded-md border border-mid-gray/20 bg-mid-gray/5 px-3 py-2 space-y-1.5"
          >
            {!current && (
              <p className="font-medium text-mid-gray">
                {t("settings.history.ai.earlier", {
                  date: formatDateTime(String(first.timestamp), i18n.language),
                })}
              </p>
            )}
            <ol className="space-y-1.5">
              {attempts.map((attempt) => (
                <Step
                  key={attempt.position}
                  attempt={attempt}
                  number={attempt.position}
                />
              ))}
            </ol>
            <p className="text-mid-gray">
              {t(`settings.history.ai.path.${first.path}`)}
              {sent &&
                ` · ${t("settings.history.ai.sent", { count: first.chars })}`}
            </p>
            {first.role === "fallback" && (
              <p className="text-warning">
                {t("settings.history.ai.reversed")}
              </p>
            )}
          </div>
        );
      })}
    </div>
  );
};
