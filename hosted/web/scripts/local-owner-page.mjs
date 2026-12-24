import { receiveLocalOwnerProof } from "./local-owner-handoff.mjs";

const status = document.querySelector("output");
const requestLabel = document.querySelector("#owner-request");
const api = "/api/hosted/v1/";
const overview = "/admin/overview";
const post = (path, body) => fetch(api + path, {
  method: "POST", redirect: "error",
  headers: { "Content-Type": "application/json" }, body: JSON.stringify(body),
});

async function signIn() {
  if (location.protocol !== "https:" || location.hostname !== "localhost" || !location.port) throw new Error();
  const current = await fetch(`${api}admin/overview`, { cache: "no-store", redirect: "error" });
  if (current.ok) return location.replace(overview);
  if (current.status !== 401) throw new Error();
  const start = await post("auth/admin/sign-in/options", {});
  if (!start.ok) throw new Error();
  const { publicKey } = (await start.json()).data;
  status.textContent = "Подтверди этот запрос командой OwnerApprove.";
  const proof = await receiveLocalOwnerProof(publicKey, request => { requestLabel.textContent = request; });
  const verify = await post("auth/admin/sign-in/verify", proof);
  if (!verify.ok) throw new Error();
  const data = (await verify.json()).data;
  if (data.second_factor_required === true) {
    status.textContent = "Нужен второй фактор. Используй обычный вход.";
  } else if (data.signed_in === true) {
    location.replace(overview);
  } else {
    throw new Error();
  }
}

await signIn().catch(() => {
  requestLabel.textContent = "";
  status.textContent = "Вход не подтверждён. Обнови страницу и повтори.";
});
