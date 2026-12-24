// Local launcher behavior is bound to the exact HTTPS origin selected at build time.
const mode = /^local-hosted-(\d{4,5})$/.exec(import.meta.env.MODE);
export const localOwnerOrigin = mode ? `https://localhost:${mode[1]}` : null;
