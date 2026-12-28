import React from "react";
import { ArrowLeftRight, Check, TriangleAlert } from "lucide-react";
import { useTranslation } from "react-i18next";
import { statusText } from "./labels";
import type { LlmStatus } from "./llmStatus";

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
  notSetUp: { Icon: TriangleAlert, icon: "text-error", text: "text-error" },
} as const;

export const LlmStatusLine: React.FC<{
  status: LlmStatus;
  redone: boolean;
}> = ({ status, redone }) => {
  const { t } = useTranslation();
  const { Icon, icon, text } = LOOK[status.kind];
  return (
    <p className={`flex min-w-0 items-start gap-1.5 text-xs ${text}`}>
      <Icon className={`mt-1 h-3.5 w-3.5 shrink-0 ${icon}`} aria-hidden />
      <span className="min-w-0 break-words leading-5">
        {statusText(t, status, redone)}
      </span>
    </p>
  );
};
