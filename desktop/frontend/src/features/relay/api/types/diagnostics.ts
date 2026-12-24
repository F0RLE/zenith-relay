export type RelayStorageInfo = {
  rootPath: string;
  configPath: string;
  dataPath: string;
  databasePath: string;
  profilesPath: string | null;
  recoveryPath: string;
  cachePath: string;
  tempPath: string;
  logsPath: string;
  errorLogsPath: string;
  crashLogsPath: string;
  operationLogsPath: string;
};

export type DiagnosticSettings = {
  debugEnabled: boolean;
};
