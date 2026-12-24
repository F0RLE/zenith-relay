"""Responses SDK contract against the disposable Rust/Caddy fixture."""

import os
import ssl
import sys
from uuid import UUID

from httpx2 import Response
from openai import ConflictError, DefaultHttpx2Client, OpenAI


def run(origin: str, ca: str, abort: bool) -> str:
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    tls.load_verify_locations(cafile=ca)
    with OpenAI(
        api_key=os.environ["RELAY_TEST_SDK_KEY"],
        base_url=f"{origin}/v1",
        max_retries=0,
        timeout=8.0,
        http_client=DefaultHttpx2Client(verify=tls, trust_env=False, follow_redirects=False),
    ) as client:
        assert [model.id for model in client.models.list().data] == ["fixture-text"]
        operation = "sdk-abort" if abort else "sdk-complete"
        request = dict(
            model="fixture-text",
            input="x" * 1000,
            max_output_tokens=100,
            store=False,
            stream=True,
            extra_headers={"Idempotency-Key": operation},
        )
        events = []
        with client.responses.with_streaming_response.create(**request) as reply:
            request_id = str(UUID(reply.headers["x-request-id"]))
            for event in reply.parse():
                events.append(event.type)
                if event.type == "response.output_text.delta":
                    assert event.delta == "OK \u2713"
                    if abort:
                        break
                elif event.type == "response.completed":
                    assert event.response.output_text == "OK \u2713"
                    assert event.response.usage.input_tokens == 1000
                    assert event.response.usage.input_tokens_details.cached_tokens == 100
                    assert event.response.usage.output_tokens == 20
        expected = ["response.created", "response.output_text.delta"]
        if not abort:
            expected.append("response.completed")
        assert events == expected, events

        url = f"{origin}/api/hosted/v1/requests/{request_id}/status"
        receipt = client.get(url, cast_to=Response).json()["data"]
        if abort:
            assert receipt["execution"] in ("dispatched", "uncertain"), receipt
            assert receipt["charge_micro_usd"] is None
        else:
            assert receipt["execution"] == "completed", receipt
            assert receipt["basis"] == "provider_final"
            assert receipt["charge_micro_usd"] == "2840"
        try:
            with client.responses.with_streaming_response.create(**request):
                raise AssertionError("repeated operation was accepted")
        except ConflictError as err:
            assert err.request_id == request_id
            assert err.response.headers["x-should-retry"] == "false"
            code = "relay_request_in_progress" if abort else "relay_request_result_unavailable"
            assert err.response.json()["error"]["code"] == code
        return request_id


if __name__ == "__main__":
    port, certificate, mode = sys.argv[1:]
    assert mode in ("abort", "complete")
    print(run(f"https://localhost:{int(port)}", certificate, mode == "abort"))
