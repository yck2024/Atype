import React, { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { ArrowDown, ArrowUp, Sparkles, X } from "lucide-react";
import { commands } from "@/bindings";
import { useSettings } from "../../../hooks/useSettings";
import { Dropdown } from "../../ui/Dropdown";
import { SettingContainer } from "../../ui/SettingContainer";

const DEFAULT_MAX = 5;

const errorText = (error: unknown) =>
  error instanceof Error ? error.message : String(error);

/** The Shift+F2 rotation on the 後處理 page: pick, order and remove styles. */
export const StyleRotationRow: React.FC = () => {
  const { t } = useTranslation();
  const { getSetting } = useSettings();
  const prompts = getSetting("post_process_prompts") || [];
  const activeId = getSetting("post_process_selected_prompt_id") || null;
  const [ids, setIds] = useState<string[]>([]);
  const [max, setMax] = useState(DEFAULT_MAX);
  const [busy, setBusy] = useState(false);

  const load = useCallback(async () => {
    try {
      const result = await commands.getStyleRotation();
      if (result.status === "ok") {
        setIds(result.data.ids);
        setMax(result.data.max);
      }
    } catch (error) {
      console.error("Failed to load the AI style rotation:", error);
    }
  }, []);

  // Reload when prompts change: a deleted prompt drops out of the rotation.
  const promptKey = prompts.map((p) => p.id).join("\n");
  useEffect(() => {
    load();
  }, [load, promptKey]);

  const save = async (next: string[]) => {
    setBusy(true);
    try {
      const result = await commands.setStyleRotation(next);
      if (result.status === "ok") {
        setIds(result.data.ids);
      } else {
        toast.error(
          t("settings.atype.styleRotation.saveFailed", { error: result.error }),
        );
      }
    } catch (error) {
      toast.error(
        t("settings.atype.styleRotation.saveFailed", {
          error: errorText(error),
        }),
      );
    } finally {
      setBusy(false);
    }
  };

  const move = (index: number, by: number) => {
    const next = [...ids];
    const [item] = next.splice(index, 1);
    next.splice(index + by, 0, item);
    save(next);
  };

  const nameOf = (id: string) => prompts.find((p) => p.id === id)?.name ?? id;
  const full = ids.length >= max;
  const addable = prompts
    .filter((p) => !ids.includes(p.id))
    .map((p) => ({ value: p.id, label: p.name }));

  const iconButton =
    "p-1 rounded text-mid-gray hover:text-text hover:bg-mid-gray/15 disabled:opacity-30 disabled:pointer-events-none cursor-pointer";

  return (
    <SettingContainer
      title={t("settings.atype.styleRotation.title")}
      description={t("settings.atype.styleRotation.description", { max })}
      descriptionMode="tooltip"
      grouped={true}
      layout="stacked"
    >
      <div className="space-y-2">
        <ol className="space-y-1">
          {ids.map((id, index) => (
            <li
              key={id}
              className="flex items-center gap-2 px-3 py-1.5 rounded-md bg-mid-gray/10 text-sm"
            >
              <span className="w-5 shrink-0 text-mid-gray tabular-nums">
                {index + 1}
              </span>
              <span className="flex-1 min-w-0 truncate">{nameOf(id)}</span>
              {id === activeId && (
                <Sparkles
                  className="w-3.5 h-3.5 shrink-0 text-logo-primary"
                  aria-hidden="true"
                />
              )}
              <button
                type="button"
                className={iconButton}
                aria-label={t("settings.atype.styleRotation.moveUp")}
                title={t("settings.atype.styleRotation.moveUp")}
                disabled={busy || index === 0}
                onClick={() => move(index, -1)}
              >
                <ArrowUp className="w-3.5 h-3.5" />
              </button>
              <button
                type="button"
                className={iconButton}
                aria-label={t("settings.atype.styleRotation.moveDown")}
                title={t("settings.atype.styleRotation.moveDown")}
                disabled={busy || index === ids.length - 1}
                onClick={() => move(index, 1)}
              >
                <ArrowDown className="w-3.5 h-3.5" />
              </button>
              <button
                type="button"
                className={iconButton}
                aria-label={t("settings.atype.styleRotation.remove")}
                title={t("settings.atype.styleRotation.remove")}
                disabled={busy || ids.length <= 1}
                onClick={() => save(ids.filter((x) => x !== id))}
              >
                <X className="w-3.5 h-3.5" />
              </button>
            </li>
          ))}
        </ol>
        <Dropdown
          className="min-w-56"
          selectedValue={null}
          placeholder={
            full
              ? t("settings.atype.styleRotation.full", { max })
              : t("settings.atype.styleRotation.add")
          }
          options={addable}
          onSelect={(id) => save([...ids, id])}
          disabled={busy || full || addable.length === 0}
        />
      </div>
    </SettingContainer>
  );
};
