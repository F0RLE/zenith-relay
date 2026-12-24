import { useCallback, useEffect, useRef, useState } from "react";

type Action = "save" | "check";
type Failure = { phase: "load" | Action; code?: string };
type SaveResult<Setting> = { ok: boolean; value: Setting | undefined };
type SettingState<Setting> = { setting?: Setting; failure?: Failure; action?: Action };

export function useApplicationSetting<Application extends string, Setting>(
  application: Application,
  read: (application: Application) => Promise<Setting>,
) {
  const [{ setting, failure, action }, setState] = useState<SettingState<Setting>>({});
  const scope = useRef<{ saving: boolean } | null>(null);

  const reload = useCallback(() => {
    if (scope.current?.saving) return false;
    setState({});
    const current = { saving: false };
    scope.current = current;
    void read(application).then(
      (setting) => { if (scope.current === current) setState({ setting }); },
      () => { if (scope.current === current) setState({ failure: { phase: "load" } }); },
    );
    return true;
  }, [application, read]);

  useEffect(() => {
    reload();
    return () => { scope.current = null; };
  }, [reload]);

  const saveSetting = async (save: () => Promise<SaveResult<Setting>>, phase: Action = "save") => {
    const current = scope.current;
    if (!current || current.saving || setting === undefined) return;
    current.saving = true;
    setState({ setting, action: phase });
    try {
      const { ok, value = setting } = await save();
      if (scope.current !== current) return;
      setState(ok ? { setting: value } : { setting: value, failure: { phase } });
    } catch (error) {
      if (scope.current !== current) return;
      const code = String((error as { code?: unknown } | null)?.code ?? "");
      setState({ setting, failure: { phase, code } });
    } finally {
      current.saving = false;
    }
  };

  return { setting, failure, saving: !!action, action, reload, saveSetting };
}
