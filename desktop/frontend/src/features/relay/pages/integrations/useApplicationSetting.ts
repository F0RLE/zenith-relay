import { useCallback, useEffect, useRef, useState } from "react";

type Failure = { phase: "load" } | { phase: "save"; code?: string };
type SaveResult<Setting> = { ok: boolean; value: Setting | undefined };
type SettingState<Setting> = { setting?: Setting; failure?: Failure; saving?: boolean };

export function useApplicationSetting<Application extends string, Setting>(
  application: Application | null,
  read: (application: Application) => Promise<Setting>,
) {
  const [{ setting, failure, saving = false }, setState] = useState<SettingState<Setting>>({});
  const [reloadVersion, setReloadVersion] = useState(0);
  const scope = useRef<{ saving: boolean } | null>(null);

  useEffect(() => {
    setState({});
    if (application === null) return;
    const current = { saving: false };
    scope.current = current;
    void read(application).then(
      (setting) => { if (scope.current === current) setState({ setting }); },
      () => { if (scope.current === current) setState({ failure: { phase: "load" } }); },
    );
    return () => { scope.current = null; };
  }, [application, read, reloadVersion]);

  const reload = useCallback(() => {
    if (!scope.current || scope.current.saving) return false;
    scope.current = null;
    setReloadVersion((value) => value + 1);
    return true;
  }, []);

  const saveSetting = async (save: () => Promise<SaveResult<Setting>>) => {
    const current = scope.current;
    if (!current || current.saving || setting === undefined) return;
    current.saving = true;
    setState({ setting, saving: true });
    try {
      const { ok, value = setting } = await save();
      if (scope.current !== current) return;
      setState(ok ? { setting: value } : { setting: value, failure: { phase: "save" } });
    } catch (error) {
      if (scope.current !== current) return;
      const code = error && typeof error === "object" && "code" in error ? String(error.code) : "";
      setState({ setting, failure: { phase: "save", code } });
    } finally {
      current.saving = false;
    }
  };

  return { setting, failure, saving, reload, saveSetting };
}
