import { endpoints, requestIdHeader, type ExampleOutput, type Field } from "./docsContent";
import type { ImageDocsSection } from "./docsLinks";

export const imageModels = {
  gptImage: "gpt-image-2.6-sunburst",
  nanoBanana: "gemini-nano-banana-2.1",
  grokImagine: "grok-imagine-image-2.0",
} as const;

type ImageFormat = "curl" | "powershell" | "python" | "node";

export const imageCatalogParams: readonly Field[] = [
  ["operation", "docs.image.catalogOperation", "imageEditModels"],
  ["preset", "docs.image.catalogPreset"],
];
export const imageCatalogFields: readonly Field[] = [
  ["data[].id", "docs.image.id"],
  ["data[].preset", "docs.image.offerPreset"],
  ["data[].width / height", "docs.image.offerDimensions"],
  ["data[].price_micro_usd_per_image", "docs.image.price"],
  ["data[].tariff_revision", "docs.image.revision"],
];
export const imageHeaders: readonly Field[] = [
  ["Authorization: Bearer …", "docs.field.authorization"],
  ["Idempotency-Key", "docs.image.operationKey", "imageOperationKey"],
];
export const imageParams: readonly Field[] = [
  ["model", "docs.image.model"],
  ["prompt", "docs.image.prompt"],
  ["preset", "docs.image.preset"],
];
export const imageEditParams: readonly Field[] = [
  ["model", "docs.image.editModel"],
  ["prompt", "docs.image.editPrompt"],
  ["image", "docs.image.editFile"],
  ["preset", "docs.image.preset"],
];
export const imageResult: readonly Field[] = [
  ["created", "docs.image.created"],
  ["data[0].b64_json", "docs.image.base64"],
  ["data[0].mime_type", "docs.image.mime"],
  ["data[0].width / height", "docs.image.dimensions"],
  ["X-Request-Id", "docs.image.requestId"],
];

const prompt = "A copper observatory above the clouds at dusk";
const preset = "square";
const json = (value: unknown) => JSON.stringify(value, null, 2);
const result: ExampleOutput = {
  headers: requestIdHeader,
  body: json({ created: 1795680000, data: [{ b64_json: "…", mime_type: "image/png", width: 1024, height: 1024 }] }),
};

export function imageExample(base: string, section: ImageDocsSection, format: ImageFormat):
{ code: string; response: ExampleOutput } {
  if (section === "imageEdits") return { code: editExample(base, format), response: result };
  const catalog = section === "imageModels";
  const model = section === "imageModels" || section === "imageGeneration" ? imageModels.gptImage : imageModels[section];
  const path = endpoints[catalog ? "imageModels" : "imageGeneration"].path;
  const url = `${base.replace(/\/v1\/?$/, "")}${path}${catalog ? `?operation=generate&preset=${preset}` : ""}`;
  const body = json({ model, prompt, preset });
  const response: ExampleOutput = catalog ? {
    body: json({ object: "list", data: [{
      id: model, object: "model", preset, width: 1024, height: 1024,
      price_micro_usd_per_image: "50000", tariff_revision: "1",
    }] }),
  } : result;
  const code = format === "curl" ? (catalog
    ? `curl --fail-with-body "${url}" \\\n  -H "Authorization: Bearer $RELAY_API_KEY"`
    : `curl -i --fail-with-body "${url}" \\
  -H "Authorization: Bearer $RELAY_API_KEY" \\
  -H "Idempotency-Key: $RELAY_OPERATION_ID" \\
  -H "Content-Type: application/json" \\
  --data '${body}'`)
    : format === "powershell" ? (catalog
      ? `Invoke-RestMethod '${url}' \`
  -Headers @{ Authorization = "Bearer $env:RELAY_API_KEY" }`
      : `$headers = @{
  Authorization = "Bearer $env:RELAY_API_KEY"
  'Idempotency-Key' = $env:RELAY_OPERATION_ID
}
$result = Invoke-RestMethod '${url}' \`
  -Method Post -Headers $headers -ContentType 'application/json' \`
  -ResponseHeadersVariable responseHeaders -Body @'
${body}
'@
$responseHeaders['X-Request-Id']
$image = $result.data[0]
$ext = if ($image.mime_type -eq 'image/png') { 'png' } else { 'jpg' }
[IO.File]::WriteAllBytes("image.$ext", [Convert]::FromBase64String($image.b64_json))`)
    : format === "python" ? (catalog
      ? `import os
from urllib.request import Request, urlopen

req = Request("${url}", headers={
    "Authorization": f"Bearer {os.environ['RELAY_API_KEY']}",
})
with urlopen(req, timeout=180) as res:
    print(res.read().decode())`
      : `import base64, json, os
from pathlib import Path
from urllib.request import Request, urlopen

req = Request("${url}", headers={
    "Authorization": f"Bearer {os.environ['RELAY_API_KEY']}",
    "Idempotency-Key": os.environ["RELAY_OPERATION_ID"],
    "Content-Type": "application/json",
}, data=json.dumps(${body}).encode())

with urlopen(req, timeout=180) as res:
    print(res.headers.get("X-Request-Id"))
    image = json.load(res)["data"][0]
ext = "png" if image["mime_type"] == "image/png" else "jpg"
Path(f"image.{ext}").write_bytes(base64.b64decode(image["b64_json"]))`)
    : (catalog
      ? `const res = await fetch("${url}", {
  headers: { Authorization: \`Bearer \${process.env.RELAY_API_KEY}\` },
});
if (!res.ok) throw new Error(await res.text());
console.log(await res.json());`
      : `import { writeFile } from "node:fs/promises";

const res = await fetch("${url}", {
  method: "POST",
  headers: {
    Authorization: \`Bearer \${process.env.RELAY_API_KEY}\`,
    "Idempotency-Key": process.env.RELAY_OPERATION_ID,
    "Content-Type": "application/json",
  },
  body: JSON.stringify(${body}),
  signal: AbortSignal.timeout(180_000),
});
console.log(res.headers.get("X-Request-Id"));
if (!res.ok) throw new Error(await res.text());
const { data: [image] } = await res.json();
const ext = image.mime_type === "image/png" ? "png" : "jpg";
await writeFile(\`image.\${ext}\`, Buffer.from(image.b64_json, "base64"));`);
  return { code, response };
}

function editExample(base: string, format: ImageFormat) {
  const url = new URL(endpoints.imageEdits.path, base).href;
  const model = imageModels.gptImage;
  const editPrompt = "Replace the background with dark blue. Keep the subject unchanged.";
  switch (format) {
    case "curl": return `curl --fail-with-body "${url}" \\
  -H "Authorization: Bearer $RELAY_API_KEY" \\
  -H "Idempotency-Key: $RELAY_OPERATION_ID" \\
  -F "model=${model}" \\
  -F "prompt=${editPrompt}" \\
  -F "preset=${preset}" \\
  -F "image=@input.png" -D response.headers -o response.json &&
ext=$(jq -r '.data[0].mime_type | if . == "image/png" then "png" else "jpg" end' response.json) &&
jq -r '.data[0].b64_json' response.json | base64 --decode > "edited.$ext"`;
    case "powershell": return `$headers = @{
  Authorization = "Bearer $env:RELAY_API_KEY"
  'Idempotency-Key' = $env:RELAY_OPERATION_ID
}
$form = @{
  model = '${model}'
  prompt = '${editPrompt}'
  preset = '${preset}'
  image = Get-Item './input.png'
}
$result = Invoke-RestMethod '${url}' \`
  -Method Post -Headers $headers -Form $form -MaximumRedirection 0 \`
  -ResponseHeadersVariable responseHeaders
$responseHeaders['X-Request-Id']
$image = $result.data[0]
$ext = if ($image.mime_type -eq 'image/png') { 'png' } else { 'jpg' }
[IO.File]::WriteAllBytes("edited.$ext", [Convert]::FromBase64String($image.b64_json))`;
    case "python": return `import base64, os
from pathlib import Path
from openai import OpenAI

client = OpenAI(base_url="${new URL("/v1", base).href}",
                api_key=os.environ["RELAY_API_KEY"],
                max_retries=0, timeout=180.0)
with Path("input.png").open("rb") as file:
    response = client.images.with_raw_response.edit(
        model="${model}",
        prompt="${editPrompt}",
        image=file,
        extra_body={"preset": "${preset}"},
        extra_headers={"Idempotency-Key": os.environ["RELAY_OPERATION_ID"]},
    )
print(response.headers.get("X-Request-Id"))
image = response.http_response.json()["data"][0]
ext = "png" if image["mime_type"] == "image/png" else "jpg"
Path(f"edited.{ext}").write_bytes(base64.b64decode(image["b64_json"]))`;
    case "node": return `import { readFile, writeFile } from "node:fs/promises";

const form = new FormData();
form.set("model", "${model}");
form.set("prompt", "${editPrompt}");
form.set("preset", "${preset}");
form.set("image", new Blob([await readFile("input.png")], { type: "image/png" }), "input.png");

const res = await fetch("${url}", {
  method: "POST",
  headers: {
    Authorization: \`Bearer \${process.env.RELAY_API_KEY}\`,
    "Idempotency-Key": process.env.RELAY_OPERATION_ID,
  },
  body: form,
  redirect: "error",
  signal: AbortSignal.timeout(180_000),
});
console.log(res.headers.get("X-Request-Id"));
if (!res.ok) throw new Error(await res.text());
const { data: [image] } = await res.json();
const ext = image.mime_type === "image/png" ? "png" : "jpg";
await writeFile(\`edited.\${ext}\`, Buffer.from(image.b64_json, "base64"));`;
  }
}
