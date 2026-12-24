export function supplyPost(owner, origin, csrf) {
  return async (url, data, { client = owner.request, token, site = origin } = {}) =>
    client.post(url, { headers: { Origin: site, "X-Relay-CSRF": token ?? await csrf() }, data });
}
