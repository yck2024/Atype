import React from "react";
import { ArrowLeftRight, Check, TriangleAlert } from "lucide-react";
import { useTranslation } from "react-i18next";
import { statusText } from "./labels";
import { fieldsRefused, type LlmStatus } from "./llmStatus";

// Colour, icon and words: never colour alone.
const LOOK = {
  answered: { Icon: Check, icon: "text-logo-primary", text: "text-text/60" },
  answeredAfterFallback: {
    Icon: ArrowLeftRight,
    icon: "text-warning",
    text: "text-warning",
  },
  fallback: {
    Icon: ArrowLeftRight,
    icon: "text-warning",
    text: "text-warning",
  },
  failed: { Icon: TriangleAlert, icon: "text-error", text: "text-error" },
  empty: { Icon: TriangleAlert, icon: "text-error", text: "text-error" },
  notSetUp: { Icon: TriangleAlert, icon: "text-error", text: "text-error" },
} as const;

export const LlmStatusLine: React.FC<{
  status: LlmStatus | null;
  redone: boolean;
  /** An earlier call of the entry failed or fell back. */
  earlierProblem: boolean;
}> = ({ status, redone, earlierProblem }) => {
  const { t } = useTranslation();
  // Without a current status only an earlier problem is worth a line.
  if (!status && !earlierProblem) return <span />;
  // An answer without the user's parameters is not a plain success.
  const kind = status?.kind ?? "answeredAfterFallback";
  const { Icon, icon, text } =
    LOOK[
      kind === "answered" && fieldsRefused(status)
        ? "answeredAfterFallback"
        : kind
    ];
  const words = [
    status && statusText(t, status, redone),
    earlierProblem && t("settings.history.ai.earlierProblem"),
  ]
    .filter(Boolean)
    .join(" · ");
  return (
    <p className={`flex min-w-0 items-start gap-1.5 text-xs ${text}`}>
      <Icon className={`mt-1 h-3.5 w-3.5 shrink-0 ${icon}`} aria-hidden />
      <span className="min-w-0 break-words leading-5">{words}</span>
    </p>
  );
};
