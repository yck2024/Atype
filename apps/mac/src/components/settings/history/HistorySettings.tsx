import React, { useCallback, useEffect, useRef, useState } from "react";
import { convertFileSrc } from "@tauri-apps/api/core";
import { readFile } from "@tauri-apps/plugin-fs";
import {
  BookPlus,
  Check,
  ChevronDown,
  ChevronUp,
  Copy,
  FolderOpen,
  RotateCcw,
  Star,
  Trash2,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import {
  commands,
  events,
  type HistoryEntry,
  type HistoryUpdatePayload,
} from "@/bindings";
import { useOsType } from "@/hooks/useOsType";
import { formatDateTime } from "@/utils/dateFormat";
import { AudioPlayer, AudioPlayerGroup } from "../../ui/AudioPlayer";
import { Button } from "../../ui/Button";
import { Input } from "../../ui/Input";
import { LlmPatterns } from "../atype/history/LlmPatterns";
import { LlmStatusLine } from "../atype/history/LlmStatusLine";
import { LlmSteps } from "../atype/history/LlmSteps";
import { entryTexts, isProblem, llmStatus } from "../atype/history/llmStatus";
import { Segmented } from "../atype/history/Segmented";
import { copyToClipboard } from "./clipboard";

const IconButton: React.FC<{
  onClick: () => void;
  onMouseDown?: () => void;
  title: string;
  disabled?: boolean;
  active?: boolean;
  children: React.ReactNode;
}> = ({ onClick, onMouseDown, title, disabled, active, children }) => (
  <button
    onClick={onClick}
    onMouseDown={onMouseDown}
    disabled={disabled}
    className={`p-1.5 rounded-md flex items-center justify-center transition-colors cursor-pointer disabled:cursor-not-allowed disabled:text-text/20 ${
      active
        ? "text-logo-primary hover:text-logo-primary/80"
        : "text-text/50 hover:text-logo-primary"
    }`}
    title={title}
  >
    {children}
  </button>
);

const PAGE_SIZE = 30;

interface OpenRecordingsButtonProps {
  onClick: () => void;
  label: string;
}

const OpenRecordingsButton: React.FC<OpenRecordingsButtonProps> = ({
  onClick,
  label,
}) => (
  <Button
    onClick={onClick}
    variant="secondary"
    size="sm"
    className="flex items-center gap-2"
    title={label}
  >
    <FolderOpen className="w-4 h-4" />
    <span>{label}</span>
  </Button>
);

export const HistorySettings: React.FC = () => {
  const { t } = useTranslation();
  const osType = useOsType();
  const [entries, setEntries] = useState<HistoryEntry[]>([]);
  const [loading, setLoading] = useState(true);
  const [hasMore, setHasMore] = useState(true);
  // Atype: show only entries where the AI step fell back or failed.
  const [problemsOnly, setProblemsOnly] = useState(false);
  // Which list a request was made for, so a late answer is dropped.
  const listRef = useRef(0);
  const sentinelRef = useRef<HTMLDivElement>(null);
  const entriesRef = useRef<HistoryEntry[]>([]);
  const loadingRef = useRef(false);

  // Keep ref in sync for use in IntersectionObserver callback
  useEffect(() => {
    entriesRef.current = entries;
  }, [entries]);

  const loadPage = useCallback(
    async (cursor?: number) => {
      const isFirstPage = cursor === undefined;
      if (!isFirstPage && loadingRef.current) return;
      loadingRef.current = true;
      if (isFirstPage) {
        listRef.current += 1;
        setLoading(true);
      }
      const list = listRef.current;

      try {
        const result = await commands.getHistoryEntries(
          cursor ?? null,
          PAGE_SIZE,
          problemsOnly,
        );
        if (list === listRef.current && result.status === "ok") {
          const { entries: newEntries, has_more } = result.data;
          setEntries((prev) =>
            isFirstPage ? newEntries : [...prev, ...newEntries],
          );
          setHasMore(has_more);
        }
      } catch (error) {
        console.error("Failed to load history entries:", error);
      } finally {
        if (list === listRef.current) {
          setLoading(false);
          loadingRef.current = false;
        }
      }
    },
    [problemsOnly],
  );

  // Initial load
  useEffect(() => {
    loadPage();
  }, [loadPage]);

  // Infinite scroll via IntersectionObserver
  useEffect(() => {
    if (loading) return;

    const sentinel = sentinelRef.current;
    if (!sentinel || !hasMore) return;

    const observer = new IntersectionObserver(
      (observerEntries) => {
        const first = observerEntries[0];
        if (first.isIntersecting) {
          const lastEntry = entriesRef.current[entriesRef.current.length - 1];
          if (lastEntry) {
            loadPage(lastEntry.id);
          }
        }
      },
      { threshold: 0 },
    );

    observer.observe(sentinel);
    return () => observer.disconnect();
  }, [loading, hasMore, loadPage]);

  // Listen for new entries added from the transcription pipeline
  useEffect(() => {
    const unlisten = events.historyUpdatePayload.listen((event) => {
      const payload: HistoryUpdatePayload = event.payload;
      if (payload.action === "added") {
        // Atype: whether it is a problem shows once its attempts are saved.
        if (!problemsOnly) setEntries((prev) => [payload.entry, ...prev]);
      } else if (payload.action === "updated") {
        setEntries((prev) =>
          prev.map((e) => (e.id === payload.entry.id ? payload.entry : e)),
        );
      } else if (payload.action === "annotated") {
        const { entry } = payload;
        setEntries((prev) => {
          if (prev.some((e) => e.id === entry.id)) {
            return prev.map((e) => (e.id === entry.id ? entry : e));
          }
          if (!problemsOnly || !isProblem(entry)) return prev;
          return [...prev, entry].sort((a, b) => b.id - a.id);
        });
      }
      // "deleted" and "toggled" are handled by optimistic updates only,
      // so we intentionally ignore them here to avoid double-mutation.
    });

    return () => {
      unlisten.then((fn) => fn());
    };
  }, [problemsOnly]);

  const toggleSaved = async (id: number) => {
    // Optimistic update
    setEntries((prev) =>
      prev.map((e) => (e.id === id ? { ...e, saved: !e.saved } : e)),
    );
    try {
      const result = await commands.toggleHistoryEntrySaved(id);
      if (result.status !== "ok") {
        // Revert on failure
        setEntries((prev) =>
          prev.map((e) => (e.id === id ? { ...e, saved: !e.saved } : e)),
        );
      }
    } catch (error) {
      console.error("Failed to toggle saved status:", error);
      // Revert on failure
      setEntries((prev) =>
        prev.map((e) => (e.id === id ? { ...e, saved: !e.saved } : e)),
      );
    }
  };

  const getAudioUrl = useCallback(
    async (fileName: string) => {
      try {
        const result = await commands.getAudioFilePath(fileName);
        if (result.status === "ok") {
          if (osType === "linux") {
            const fileData = await readFile(result.data);
            const blob = new Blob([fileData], { type: "audio/wav" });
            return URL.createObjectURL(blob);
          }
          return convertFileSrc(result.data, "asset");
        }
        return null;
      } catch (error) {
        console.error("Failed to get audio file path:", error);
        return null;
      }
    },
    [osType],
  );

  const deleteAudioEntry = async (id: number) => {
    // Optimistically remove
    setEntries((prev) => prev.filter((e) => e.id !== id));
    try {
      const result = await commands.deleteHistoryEntry(id);
      if (result.status !== "ok") {
        // Reload on failure
        loadPage();
      }
    } catch (error) {
      console.error("Failed to delete entry:", error);
      loadPage();
    }
  };

  const retryHistoryEntry = async (id: number) => {
    const result = await commands.retryHistoryEntryTranscription(id);
    if (result.status !== "ok") {
      throw new Error(String(result.error));
    }
  };

  const openRecordingsFolder = async () => {
    try {
      const result = await commands.openRecordingsFolder();
      if (result.status !== "ok") {
        throw new Error(String(result.error));
      }
    } catch (error) {
      console.error("Failed to open recordings folder:", error);
    }
  };

  let content: React.ReactNode;

  if (loading) {
    content = (
      <div className="px-4 py-3 text-center text-text/60">
        {t("settings.history.loading")}
      </div>
    );
  } else if (entries.length === 0) {
    content = (
      <div className="px-4 py-3 text-center text-text/60">
        {problemsOnly
          ? t("settings.history.ai.filter.none")
          : t("settings.history.empty")}
      </div>
    );
  } else {
    content = (
      <>
        <AudioPlayerGroup>
          <div className="divide-y divide-mid-gray/20">
            {entries.map((entry) => (
              <HistoryEntryComponent
                key={entry.id}
                entry={entry}
                onToggleSaved={() => toggleSaved(entry.id)}
                onCopyText={copyToClipboard}
                getAudioUrl={getAudioUrl}
                deleteAudio={deleteAudioEntry}
                retryTranscription={retryHistoryEntry}
              />
            ))}
          </div>
        </AudioPlayerGroup>
        {/* Sentinel for infinite scroll */}
        <div ref={sentinelRef} className="h-1" />
      </>
    );
  }

  return (
    <div className="max-w-3xl w-full mx-auto space-y-6">
      <div className="space-y-2">
        <div className="px-4 flex items-center justify-between">
          <div>
            <h2 className="text-xs font-medium text-mid-gray uppercase tracking-wide">
              {t("settings.history.title")}
            </h2>
          </div>
          <OpenRecordingsButton
            onClick={openRecordingsFolder}
            label={t("settings.history.openFolder")}
          />
        </div>
        <LlmPatterns />
        <div className="px-1">
          <Segmented
            label={t("settings.history.ai.filter.label")}
            value={problemsOnly ? "problems" : "all"}
            onChange={(value) => {
              setEntries([]);
              setLoading(true);
              setProblemsOnly(value === "problems");
            }}
            options={[
              { value: "all", label: t("settings.history.ai.filter.all") },
              {
                value: "problems",
                label: t("settings.history.ai.filter.problems"),
              },
            ]}
          />
        </div>
        <div className="bg-background border border-mid-gray/20 rounded-lg overflow-visible">
          {content}
        </div>
      </div>
    </div>
  );
};

interface HistoryEntryProps {
  entry: HistoryEntry;
  onToggleSaved: () => void;
  onCopyText: (text: string) => Promise<boolean>;
  getAudioUrl: (fileName: string) => Promise<string | null>;
  deleteAudio: (id: number) => Promise<void>;
  retryTranscription: (id: number) => Promise<void>;
}

const HistoryEntryComponent: React.FC<HistoryEntryProps> = ({
  entry,
  onToggleSaved,
  onCopyText,
  getAudioUrl,
  deleteAudio,
  retryTranscription,
}) => {
  const { t, i18n } = useTranslation();
  const [showCopied, setShowCopied] = useState(false);
  const [retrying, setRetrying] = useState(false);
  // The 「標記聽錯」 form: the misheard words and their correct spelling.
  const [misheard, setMisheard] = useState<{
    heard: string;
    term: string;
  } | null>(null);
  const textRef = useRef<HTMLParagraphElement>(null);
  const selectionRef = useRef("");

  const hasTranscription = entry.transcription_text.trim().length > 0;
  // Atype: an entry shows what was pasted; opened, it can show what was heard
  // and every model tried.
  const [open, setOpen] = useState(false);
  const [view, setView] = useState<"pasted" | "raw">("pasted");
  const { raw, pasted } = entryTexts(entry);
  const showingPasted = view === "pasted" && pasted !== null;
  const shownText = showingPasted ? pasted : raw;
  const status = llmStatus(entry);
  const hasDetails =
    hasTranscription &&
    ((pasted !== null && pasted !== raw) || entry.llm_attempts.length > 0);
  const toggleOpen = () => {
    setOpen(!open);
    setView("pasted");
  };

  // Read the selection before the click moves focus away from the text.
  const captureSelection = () => {
    const selection = window.getSelection();
    const inText =
      selection &&
      textRef.current &&
      selection.anchorNode &&
      textRef.current.contains(selection.anchorNode);
    selectionRef.current = inText ? selection.toString().trim() : "";
  };

  const openMisheard = () => {
    if (misheard) {
      setMisheard(null);
      return;
    }
    const heard = selectionRef.current;
    // Atype: the dictionary corrects what was heard, so pick words from that.
    if (showingPasted && pasted !== raw) {
      setOpen(true);
      setView("raw");
      if (!heard || !raw.includes(heard)) {
        toast.info(t("settings.history.misheardHint"));
        return;
      }
    }
    if (!heard) toast.info(t("settings.history.misheardHint"));
    setMisheard({ heard, term: "" });
  };

  const addMisheard = async () => {
    if (!misheard || !misheard.term.trim()) return;
    try {
      const result = await commands.addMisheardTerm(
        misheard.term,
        misheard.heard,
      );
      if (result.status === "ok") {
        toast.success(
          t("settings.history.misheardAdded", {
            heard: misheard.heard.trim() || "—",
            term: misheard.term.trim(),
          }),
        );
        setMisheard(null);
      } else {
        toast.error(
          t("settings.atype.errors.misheard", { error: result.error }),
        );
      }
    } catch (error) {
      toast.error(
        t("settings.atype.errors.misheard", {
          error: error instanceof Error ? error.message : String(error),
        }),
      );
    }
  };

  const handleLoadAudio = useCallback(
    () => getAudioUrl(entry.file_name),
    [getAudioUrl, entry.file_name],
  );

  const handleCopyText = async () => {
    if (!hasTranscription || !shownText) {
      return;
    }

    const copied = await onCopyText(shownText);
    if (!copied) {
      toast.error(t("settings.history.copyError"));
      return;
    }

    setShowCopied(true);
    setTimeout(() => setShowCopied(false), 2000);
  };

  const handleDeleteEntry = async () => {
    try {
      await deleteAudio(entry.id);
    } catch (error) {
      console.error("Failed to delete entry:", error);
      toast.error(t("settings.history.deleteError"));
    }
  };

  const handleRetranscribe = async () => {
    try {
      setRetrying(true);
      await retryTranscription(entry.id);
    } catch (error) {
      console.error("Failed to re-transcribe:", error);
      toast.error(t("settings.history.retranscribeError"));
    } finally {
      setRetrying(false);
    }
  };

  const formattedDate = formatDateTime(String(entry.timestamp), i18n.language);

  return (
    <div className="px-4 py-2 pb-5 flex flex-col gap-3">
      <div className="flex justify-between items-center">
        <p className="text-sm font-medium">{formattedDate}</p>
        <div className="flex items-center">
          <IconButton
            onClick={handleCopyText}
            disabled={!hasTranscription || !shownText || retrying}
            title={t("settings.history.copyToClipboard")}
          >
            {showCopied ? (
              <Check width={16} height={16} />
            ) : (
              <Copy width={16} height={16} />
            )}
          </IconButton>
          <IconButton
            onMouseDown={captureSelection}
            onClick={openMisheard}
            disabled={!hasTranscription || retrying}
            active={misheard !== null}
            title={t("settings.history.misheard")}
          >
            <BookPlus width={16} height={16} />
          </IconButton>
          <IconButton
            onClick={onToggleSaved}
            disabled={retrying}
            active={entry.saved}
            title={
              entry.saved
                ? t("settings.history.unsave")
                : t("settings.history.save")
            }
          >
            <Star
              width={16}
              height={16}
              fill={entry.saved ? "currentColor" : "none"}
            />
          </IconButton>
          <IconButton
            onClick={handleRetranscribe}
            disabled={retrying}
            title={t("settings.history.retranscribe")}
          >
            <RotateCcw
              width={16}
              height={16}
              style={
                retrying
                  ? { animation: "spin 1s linear infinite reverse" }
                  : undefined
              }
            />
          </IconButton>
          <IconButton
            onClick={handleDeleteEntry}
            disabled={retrying}
            title={t("settings.history.delete")}
          >
            <Trash2 width={16} height={16} />
          </IconButton>
        </div>
      </div>

      {open && hasDetails && pasted !== null && (
        <div>
          <Segmented
            label={t("settings.history.ai.view.label")}
            value={view}
            onChange={setView}
            options={[
              {
                value: "pasted",
                label: entry.redone
                  ? t("settings.history.ai.view.result")
                  : t("settings.history.ai.view.pasted"),
              },
              { value: "raw", label: t("settings.history.ai.view.raw") },
            ]}
          />
        </div>
      )}

      <p
        ref={textRef}
        className={`italic text-sm pb-2 ${
          retrying
            ? ""
            : hasTranscription
              ? "text-text/90 select-text cursor-text whitespace-pre-wrap break-words"
              : "text-text/40"
        }`}
        style={
          retrying
            ? { animation: "transcribe-pulse 3s ease-in-out infinite" }
            : undefined
        }
      >
        {retrying && (
          <style>{`
            @keyframes transcribe-pulse {
              0%, 100% { color: color-mix(in srgb, var(--color-text) 40%, transparent); }
              50% { color: color-mix(in srgb, var(--color-text) 90%, transparent); }
            }
          `}</style>
        )}
        {retrying
          ? t("settings.history.transcribing")
          : hasTranscription
            ? shownText || (
                <span className="text-text/40">
                  {t("settings.history.ai.view.nothing")}
                </span>
              )
            : t("settings.history.transcriptionFailed")}
      </p>

      {!retrying && (status || hasDetails) && (
        <div className="flex items-start justify-between gap-2 -mt-3">
          {status ? (
            <LlmStatusLine status={status} redone={entry.redone} />
          ) : (
            <span />
          )}
          {hasDetails && (
            <button
              type="button"
              onClick={toggleOpen}
              aria-expanded={open}
              className="flex shrink-0 items-center gap-0.5 text-xs leading-5 text-text/60 hover:text-text cursor-pointer"
            >
              {t("settings.history.ai.details")}
              {open ? (
                <ChevronUp className="h-3.5 w-3.5" aria-hidden />
              ) : (
                <ChevronDown className="h-3.5 w-3.5" aria-hidden />
              )}
            </button>
          )}
        </div>
      )}

      {open && entry.llm_attempts.length > 0 && <LlmSteps entry={entry} />}

      {misheard && (
        <div className="flex flex-wrap items-center gap-2">
          <Input
            className="w-36"
            variant="compact"
            value={misheard.heard}
            placeholder={t("settings.history.misheardHeard")}
            onChange={(e) =>
              setMisheard({ ...misheard, heard: e.target.value })
            }
            onKeyDown={(e) => e.key === "Enter" && addMisheard()}
          />
          <span className="text-text/50">→</span>
          <Input
            className="w-36"
            variant="compact"
            value={misheard.term}
            placeholder={t("settings.history.misheardTerm")}
            autoFocus
            onChange={(e) => setMisheard({ ...misheard, term: e.target.value })}
            onKeyDown={(e) => e.key === "Enter" && addMisheard()}
          />
          <Button
            variant="primary"
            size="sm"
            onClick={addMisheard}
            disabled={!misheard.term.trim()}
          >
            {t("settings.history.misheardAdd")}
          </Button>
          <Button
            variant="secondary"
            size="sm"
            onClick={() => setMisheard(null)}
          >
            {t("settings.history.misheardCancel")}
          </Button>
        </div>
      )}

      <AudioPlayer onLoadRequest={handleLoadAudio} className="w-full" />
    </div>
  );
};
