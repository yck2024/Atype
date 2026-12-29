import React, { useCallback, useEffect, useRef, useState } from "react";
import { ChevronDown, ChevronRight, TriangleAlert } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { toast } from "sonner";
import {
  commands,
  type Problem,
  type RequestFieldsView,
  type Role,
} from "@/bindings";
import { Button } from "../../ui/Button";
import { Textarea } from "../../ui/Textarea";
import { addExample } from "./addExample";

const KEY = "settings.postProcessing.requestFields";
/** Saved this long after the last keystroke. */
const SAVE_AFTER_MS = 300;

const problemText = (t: TFunction, problem: Problem): string =>
  problem.kind === "syntax"
    ? t(`${KEY}.problem.syntax`, {
        line: problem.line,
        column: problem.column,
        what: t(`${KEY}.hint.${problem.hint}`),
      })
    : t(`${KEY}.problem.${problem.kind}`, { ...problem });

interface RequestFieldsProps {
  role: Role;
  providerId: string;
  /** Changes when the examples may: the model and the address. */
  watch: string;
}

/**
 * Atype: the user's own request parameters for one model, folded away. Give it
 * a `key` with the role and provider, so typed text never moves to another.
 */
export const RequestFields: React.FC<RequestFieldsProps> = ({
  role,
  providerId,
  watch,
}) => {
  const { t } = useTranslation();
  const [view, setView] = useState<RequestFieldsView>();
  const [text, setText] = useState("");
  const [open, setOpen] = useState(false);
  // Typed and not saved yet.
  const pending = useRef<string>();
  const timer = useRef<number>();
  const latest = useRef("");

  const save = useCallback(
    async (next: string) => {
      const fail = (error: string) =>
        toast.error(t("settings.atype.errors.save", { error }));
      try {
        const result = await commands.setLlmRequestFields(
          role,
          providerId,
          next,
        );
        if (result.status === "error") fail(result.error);
        // A later keystroke has its own answer coming.
        else if (latest.current === next) setView(result.data);
      } catch (error) {
        fail(error instanceof Error ? error.message : String(error));
      }
    },
    [role, providerId, t],
  );

  const flush = useCallback(() => {
    window.clearTimeout(timer.current);
    const next = pending.current;
    pending.current = undefined;
    if (next !== undefined) void save(next);
  }, [save]);
  // Leaving the page or switching provider must not lose the last words typed.
  const flushRef = useRef(flush);
  flushRef.current = flush;
  useEffect(() => () => flushRef.current(), []);

  useEffect(() => {
    let active = true;
    commands
      .getLlmRequestFields(role, providerId)
      .then((result) => {
        if (!active) return;
        if (result.status === "error") {
          console.error("Failed to load the request parameters:", result.error);
          return;
        }
        setView(result.data);
        if (pending.current === undefined) {
          latest.current = result.data.text;
          setText(result.data.text);
        }
      })
      .catch((error) =>
        console.error("Failed to load the request parameters:", error),
      );
    return () => {
      active = false;
    };
  }, [role, providerId, watch]);

  if (!view) return null;

  const type = (next: string) => {
    setText(next);
    latest.current = next;
    pending.current = next;
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(flush, SAVE_AFTER_MS);
  };
  const tap = (example: string) => {
    const next = addExample(text, example);
    if (next === null) return;
    type(next);
    flush();
  };

  const { problem, used } = view;
  const id = `request-fields-${role}`;
  const Chevron = open ? ChevronDown : ChevronRight;

  return (
    <div className="px-4 py-2">
      <button
        type="button"
        onClick={() => setOpen(!open)}
        aria-expanded={open}
        className="flex w-full items-center gap-1 text-start text-sm font-medium cursor-pointer"
      >
        <Chevron className="h-4 w-4 shrink-0 text-mid-gray" aria-hidden />
        {t(`${KEY}.advanced`)}
        {!open && problem && (
          <span className="flex items-center gap-1 text-xs font-normal text-error">
            <TriangleAlert className="h-3.5 w-3.5" aria-hidden />
            {t(`${KEY}.hasProblem`)}
          </span>
        )}
        {!open && !problem && used && (
          <span className="text-xs font-normal text-mid-gray">
            {t(`${KEY}.isSet`)}
          </span>
        )}
      </button>

      {open && (
        <div className="mt-2 space-y-2">
          <label htmlFor={id} className="block text-sm">
            {t(`${KEY}.label.${role}`)}
          </label>
          <p className="text-xs text-mid-gray">{t(`${KEY}.differ`)}</p>
          <Textarea
            id={id}
            variant="compact"
            value={text}
            onChange={(event) => type(event.target.value)}
            onBlur={flush}
            placeholder={t(`${KEY}.placeholder`)}
            aria-invalid={!!problem}
            maxLength={4000}
            spellCheck={false}
            autoCorrect="off"
            autoCapitalize="off"
            className={`w-full font-mono !font-normal ${problem ? "!border-error" : ""}`}
          />
          <div aria-live="polite" className="space-y-1 text-xs">
            {problem && (
              <>
                <p className="text-error break-words">
                  {problemText(t, problem)}
                </p>
                <p className="text-mid-gray">
                  {t(used ? `${KEY}.lastUsed` : `${KEY}.nothingSent`)}
                </p>
                {used && (
                  <pre className="whitespace-pre-wrap break-all font-mono text-mid-gray">
                    {used}
                  </pre>
                )}
              </>
            )}
            {view.key_warning && (
              <p className="text-warning">{t(`${KEY}.keyWarning`)}</p>
            )}
          </div>
          {view.examples.length > 0 && (
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-xs text-mid-gray">
                {t(`${KEY}.examples`)}
              </span>
              {view.examples.map((example) => (
                <Button
                  key={example.id}
                  variant="secondary"
                  size="sm"
                  disabled={addExample(text, example.json) === null}
                  title={example.json}
                  onClick={() => tap(example.json)}
                >
                  {t(`${KEY}.example.${example.id}`)}
                </Button>
              ))}
            </div>
          )}
        </div>
      )}
    </div>
  );
};
