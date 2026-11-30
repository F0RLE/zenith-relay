export function supplyConfirmation(owner, origin, api, csrf) {
  const verification = api + "admin/supply/confirmations/";
  const post = async (url, data, { client = owner.request, token, site = origin } = {}) =>
    client.post(url, { headers: { Origin: site, "X-Relay-CSRF": token ?? await csrf() }, data });
  return { verification, post };
}
