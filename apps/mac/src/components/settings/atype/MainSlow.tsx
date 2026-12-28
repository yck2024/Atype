import React, { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { commands } from "@/bindings";
import { SettingContainer } from "../../ui/SettingContainer";
import { Segmented } from "./history/Segmented";

/** Atype: whether a too slow main model puts the fallback first. */
export const MainSlowRow: React.FC = () => {
  const { t } = useTranslation();
  // `undefined` until loaded.
  const [stays, setStays] = useState<boolean>();

  useEffect(() => {
    let active = true;
    commands
      .getLlmTimeoutStaysOnFallback()
      .then((result) => {
        if (!active) return;
        if (result.status === "ok") setStays(result.data);
        else
          console.error("Failed to load the slow model choice:", result.error);
      })
      .catch((error) =>
        console.error("Failed to load the slow model choice:", error),
      );
    return () => {
      active = false;
    };
  }, []);

  if (stays === undefined) return null;

  const save = async (next: boolean) => {
    const fail = (error: string) => {
      setStays(stays);
      toast.error(t("settings.atype.errors.save", { error }));
    };
    setStays(next);
    try {
      const result = await commands.setLlmTimeoutStaysOnFallback(next);
      if (result.status === "error") fail(result.error);
    } catch (error) {
      fail(error instanceof Error ? error.message : String(error));
    }
  };

  return (
    <SettingContainer
      title={t("settings.postProcessing.fallback.mainSlow.title")}
      description=""
      descriptionMode="inline"
      layout="stacked"
      grouped={true}
    >
      <div className="flex min-h-8 flex-col items-start justify-center gap-1">
        <Segmented
          label={t("settings.postProcessing.fallback.mainSlow.title")}
          value={stays ? "stay" : "once"}
          onChange={(choice) => void save(choice === "stay")}
          options={[
            {
              value: "once",
              label: t("settings.postProcessing.fallback.mainSlow.once"),
            },
            {
              value: "stay",
              label: t("settings.postProcessing.fallback.mainSlow.stay"),
            },
          ]}
        />
        {stays && (
          <p className="text-sm">
            {t("settings.postProcessing.fallback.mainSlow.stayHint")}
          </p>
        )}
      </div>
    </SettingContainer>
  );
};
