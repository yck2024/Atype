import React, { useCallback, useEffect, useState } from "react";
import { ChevronDown, ChevronRight } from "lucide-react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { commands, events, type LlmPatternsView, type Tries } from "@/bindings";
import { Button } from "../../../ui/Button";
import { modelName, reason } from "./labels";
import { seconds } from "./llmStatus";
import { Segmented } from "./Segmented";

const OPEN_KEY = "atype.history.patterns.open";
const DAYS_KEY = "atype.history.patterns.days";
const DAY_OPTIONS = [7, 30] as const;

const percent = ({ answered, tries }: Tries) =>
  tries === 0 ? 0 : Math.round((answered / tries) * 100);

const Bar: React.FC<{ rate: Tries }> = ({ rate }) => (
  <span
    aria-hidden
    className="inline-block h-1.5 w-20 shrink-0 overflow-hidden rounded-full bg-mid-gray/25"
  >
    <span
      className="block h-full bg-logo-primary"
      style={{ width: `${percent(rate)}%` }}
    />
  </span>
);

const Row: React.FC<{ label: string; children: React.ReactNode }> = ({
  label,
  children,
}) => (
  <div className="flex flex-wrap items-baseline gap-x-3">
    <dt className="w-40 shrink-0 text-mid-gray">{label}</dt>
    <dd className="flex min-w-0 flex-1 flex-wrap items-center gap-x-2">
      {children}
    </dd>
  </div>
);

/** How the current main model has been doing, at the top of the History. */
export const LlmPatterns: React.FC = () => {
  const { t } = useTranslation();
  const [view, setView] = useState<LlmPatternsView | null>(null);
  const [open, setOpen] = useState(
    () => localStorage.getItem(OPEN_KEY) === "true",
  );
  const [days, setDays] = useState(() =>
    localStorage.getItem(DAYS_KEY) === "30" ? 30 : 7,
  );
  const [confirming, setConfirming] = useState(false);

  const load = useCallback(async () => {
    const result = await commands.getLlmPatterns(days);
    if (result.status === "ok") setView(result.data);
    else console.error("Failed to load AI numbers:", result.error);
  }, [days]);

  useEffect(() => {
    load();
    const unlisten = events.historyUpdatePayload.listen((event) => {
      if (event.payload.action === "annotated") load();
    });
    return () => {
      unlisten.then((fn) => fn());
    };
  }, [load]);

  // Nothing to show until the AI step has run at least once.
  if (!view?.patterns.has_data) return null;

  const p = view.patterns;
  const model = modelName(p.provider_id, p.model);
  const enough = p.main.tries >= p.min_tries;

  const toggle = () => {
    localStorage.setItem(OPEN_KEY, String(!open));
    setOpen(!open);
  };
  const chooseDays = (value: number) => {
    localStorage.setItem(DAYS_KEY, String(value));
    setDays(value);
  };
  const clear = async () => {
    setConfirming(false);
    const result = await commands.clearLlmPatterns();
    if (result.status === "ok") {
      toast.success(t("settings.history.ai.patterns.cleared"));
    } else {
      toast.error(t("settings.history.ai.patterns.clearError"));
    }
    load();
  };

  let summary: string;
  if (!model) summary = t("settings.history.ai.patterns.noModel");
  else if (p.calls === 0)
    summary = t("settings.history.ai.patterns.noCalls", { model, days });
  else if (!enough)
    summary = t("settings.history.ai.patterns.tooFew", {
      model,
      tries: p.main.tries,
      min: p.min_tries,
    });
  else
    summary = t("settings.history.ai.patterns.answered", { model, ...p.main });
  const fallbackSummary =
    p.fallback_seen && p.calls >= p.min_tries
      ? t("settings.history.ai.patterns.fallbackShort", {
          answered: p.fallback_answered,
          calls: p.calls,
        })
      : null;

  const needTries = (tries: number) =>
    t("settings.history.ai.patterns.needTries", { min: p.min_tries, tries });

  const rate = (value: Tries) =>
    value.tries < p.min_tries ? (
      <span className="text-mid-gray">{needTries(value.tries)}</span>
    ) : (
      <>
        <span className="tabular-nums">
          {t("settings.history.ai.patterns.of", {
            answered: value.answered,
            tries: value.tries,
            percent: percent(value),
          })}
        </span>
        <Bar rate={value} />
      </>
    );

  const lengths = p.length && [p.length.short, p.length.medium, p.length.long];

  return (
    <section
      aria-label={t("settings.history.ai.patterns.title")}
      className="rounded-lg border border-mid-gray/20 text-xs"
    >
      <div className="flex items-start gap-2 px-4 py-2">
        <button
          type="button"
          onClick={toggle}
          aria-expanded={open}
          className="flex min-w-0 flex-1 items-start gap-1.5 text-start cursor-pointer"
        >
          {open ? (
            <ChevronDown className="mt-1 h-3.5 w-3.5 shrink-0" aria-hidden />
          ) : (
            <ChevronRight className="mt-1 h-3.5 w-3.5 shrink-0" aria-hidden />
          )}
          <span className="min-w-0 break-words leading-5">
            <span className="block font-medium text-mid-gray uppercase tracking-wide">
              {t("settings.history.ai.patterns.title")}
            </span>
            <span className="block">{summary}</span>
            {fallbackSummary && (
              <span className="block">{fallbackSummary}</span>
            )}
          </span>
        </button>
        <Segmented
          label={t("settings.history.ai.patterns.range")}
          value={days}
          onChange={chooseDays}
          options={DAY_OPTIONS.map((value) => ({
            value,
            label: t("settings.history.ai.patterns.days", { days: value }),
          }))}
        />
      </div>

      {open && (
        <div className="space-y-2 border-t border-mid-gray/20 px-4 py-3">
          {model && p.calls > 0 && (
            <dl className="space-y-1.5">
              <Row label={t("settings.history.ai.patterns.mainAnswered")}>
                {rate(p.main)}
              </Row>
              <Row label={t("settings.history.ai.patterns.usualTime")}>
                {p.usual_ms === null ? (
                  <span className="text-mid-gray">
                    {t("settings.history.ai.patterns.needAnswers", {
                      min: p.min_answers,
                      answered: p.main.answered,
                    })}
                  </span>
                ) : (
                  t("settings.history.ai.patterns.seconds", {
                    seconds: seconds(p.usual_ms),
                  })
                )}
              </Row>
              {p.fallback_seen && (
                <Row label={t("settings.history.ai.patterns.fallbackAnswered")}>
                  {p.calls < p.min_tries ? (
                    <span className="text-mid-gray">{needTries(p.calls)}</span>
                  ) : (
                    <span className="tabular-nums">
                      {t("settings.history.ai.patterns.fallbackOf", {
                        answered: p.fallback_answered,
                        calls: p.calls,
                      })}
                    </span>
                  )}
                  {p.main_not_asked > 0 && (
                    <span className="text-mid-gray">
                      {t("settings.history.ai.patterns.notAsked", {
                        count: p.main_not_asked,
                      })}
                    </span>
                  )}
                </Row>
              )}
              <Row label={t("settings.history.ai.patterns.topFailure")}>
                {p.top_failure ? (
                  t("settings.history.ai.patterns.topFailureValue", {
                    reason: reason(
                      t,
                      p.top_failure.error,
                      p.top_failure.http_status,
                    ),
                    count: p.top_failure.count,
                    failures: p.failures,
                  })
                ) : (
                  <span className="text-mid-gray">
                    {p.failures === 0
                      ? t("settings.history.ai.patterns.noFailures")
                      : t("settings.history.ai.patterns.fewFailures", {
                          count: p.failures,
                        })}
                  </span>
                )}
              </Row>
            </dl>
          )}

          {p.length && lengths && (
            <div className="space-y-1.5 pt-1">
              <p className="text-mid-gray">
                {t("settings.history.ai.patterns.byLength", {
                  path: t(`settings.history.ai.path.${p.length.path}`),
                  seconds: seconds(p.length.limit_ms),
                })}
              </p>
              <dl className="space-y-1.5">
                {(["short", "medium", "long"] as const).map((size, i) => (
                  <Row
                    key={size}
                    label={t(`settings.history.ai.patterns.${size}`)}
                  >
                    {rate(lengths[i])}
                  </Row>
                ))}
              </dl>
              {days === 7 && lengths.some((l) => l.tries < p.min_tries) && (
                <button
                  type="button"
                  onClick={() => chooseDays(30)}
                  className="cursor-pointer underline text-mid-gray hover:text-text"
                >
                  {t("settings.history.ai.patterns.try30")}
                </button>
              )}
            </div>
          )}

          <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
            <p className="text-mid-gray">
              {view.history_off
                ? t("settings.history.ai.patterns.historyOff")
                : t("settings.history.ai.patterns.privacy")}
            </p>
            {confirming ? (
              <span className="flex items-center gap-2">
                <span>{t("settings.history.ai.patterns.confirm")}</span>
                <Button variant="danger" size="sm" onClick={clear}>
                  {t("settings.history.ai.patterns.confirmYes")}
                </Button>
                <Button
                  variant="secondary"
                  size="sm"
                  autoFocus
                  onClick={() => setConfirming(false)}
                >
                  {t("settings.history.misheardCancel")}
                </Button>
              </span>
            ) : (
              <Button
                variant="secondary"
                size="sm"
                onClick={() => setConfirming(true)}
              >
                {t("settings.history.ai.patterns.clear")}
              </Button>
            )}
          </div>
        </div>
      )}
    </section>
  );
};
