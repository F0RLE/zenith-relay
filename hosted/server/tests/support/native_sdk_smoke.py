"""Native Python SDKs through the disposable Relay HTTPS fixture."""

import os
import ssl
import sys
from uuid import UUID

import httpx2
from anthropic import Anthropic, APIStatusError, AuthenticationError, ConflictError
from google import genai
from google.genai import errors, types


TEXT = "OK \u2713"


def assert_body(message):
    assert message.content[0].text == TEXT
    assert message.stop_reason == "end_turn"
    assert message.usage.input_tokens == 3
    assert message.usage.cache_read_input_tokens == 5
    assert message.usage.output_tokens == 2


def messages(http, origin, key, model, mode):
    with Anthropic(
        api_key=key,
        base_url=origin,
        default_headers={"anthropic-version": "2026-10-21"},
        max_retries=0,
        http_client=http,
    ) as client:
        history = [{"role": "user", "content": "Hello"}]
        request = dict(model=model, messages=history, max_tokens=64)
        if mode == "interrupt":
            with client.messages.stream(
                **request, extra_headers={"Idempotency-Key": "sdk-claude-interrupt"}
            ) as stream:
                stream_id = stream.request_id
                assert next(stream.text_stream) == TEXT
                try:
                    stream.get_final_message()
                except APIStatusError as error:
                    assert error.request_id == stream_id
                    assert error.body["error"]["message"] == "relay_outcome_pending"
                else:
                    raise AssertionError("unfinished Claude stream returned a final message")
            return (stream_id,)

        count = client.messages.count_tokens(
            model=model, messages=history, system="Keep it short."
        )
        assert count.input_tokens == 17
        count_id = UUID(count._request_id)
        try:
            client.with_options(api_key="fixture-invalid-key").messages.create(**request)
        except AuthenticationError as error:
            assert UUID(error.request_id) != count_id
            assert error.response.json()["request_id"] == error.request_id
            assert "x-request-id" not in error.response.headers
        else:
            raise AssertionError("invalid Claude key accepted")

        operation = {"Idempotency-Key": "sdk-claude-json"}
        reply = client.messages.create(**request, extra_headers=operation)
        assert_body(reply)
        json_id = reply._request_id

        with client.messages.stream(
            **request, extra_headers={"Idempotency-Key": "sdk-claude-sse"}
        ) as stream:
            stream_id = stream.response.headers["x-request-id"]
            assert stream.request_id == stream_id
            events = list(stream)
            assert events[-1].type == "message_stop"
            assert "".join(event.text for event in events if event.type == "text") == TEXT
            assert_body(stream.get_final_message())

        try:
            client.messages.create(**request, extra_headers=operation)
        except ConflictError as error:
            assert error.request_id == json_id
            assert error.response.headers["x-should-retry"] == "false"
            assert error.response.json()["error"]["message"] == "relay_request_result_unavailable"
        else:
            raise AssertionError("duplicate Claude request was accepted")
        return json_id, stream_id


def gemini(http, origin, key, model, mode):
    options = types.HttpOptions(
        base_url=origin,
        api_version="v1beta",
        retry_options=types.HttpRetryOptions(attempts=1),
        httpx_client=http,
    )
    with genai.Client(api_key=key, enterprise=False, http_options=options) as client:
        request = dict(model=model, contents="Reply with OK.")

        def config(mode):
            return types.GenerateContentConfig(
                max_output_tokens=1000,
                http_options=types.HttpOptions(headers={"Idempotency-Key": f"sdk-gemini-{mode}"}),
            )

        if mode == "interrupt":
            chunks = client.models.generate_content_stream(**request, config=config("interrupt"))
            first = next(chunks)
            stream_id = first.sdk_http_response.headers["x-request-id"]
            assert first.text == TEXT
            try:
                list(chunks)
            except errors.ServerError as error:
                assert error.code == 503 and error.status == "UNAVAILABLE"
                assert error.message == "relay_outcome_pending"
            else:
                raise AssertionError("unfinished Gemini stream ended without an error")
            return (stream_id,)

        reply = client.models.generate_content(**request, config=config("json"))
        assert reply.text == TEXT
        assert reply.candidates[0].finish_reason == "STOP"
        assert reply.usage_metadata.total_token_count == 14
        json_id = reply.sdk_http_response.headers["x-request-id"]

        model_turn = reply.candidates[0].content
        assert [part.thought_signature for part in model_turn.parts] == [
            b"fixture-first", b"fixture-last"
        ]
        history = [
            types.UserContent(parts=[types.Part(text=request["contents"])]),
            model_turn,
            types.UserContent(parts=[types.Part(text="Continue.")]),
        ]
        assert client.models.count_tokens(model=model, contents=history).total_tokens == 11
        stream = list(
            client.models.generate_content_stream(model=model, contents=history, config=config("sse"))
        )
        assert "".join(chunk.text or "" for chunk in stream) == TEXT
        assert stream[1].candidates[0].finish_reason == "STOP"
        assert not stream[-1].candidates
        assert stream[-1].usage_metadata.total_token_count == 14
        stream_ids = {chunk.sdk_http_response.headers["x-request-id"] for chunk in stream}
        assert len(stream_ids) == 1

        try:
            client.models.generate_content(**request, config=config("json"))
        except errors.ClientError as error:
            assert error.code == 409 and error.status == "ABORTED"
            assert error.response.headers["x-request-id"] == json_id
            assert error.response.headers["x-should-retry"] == "false"
            assert error.message == "relay_request_result_unavailable"
        else:
            raise AssertionError("duplicate Gemini request was accepted")
        return json_id, stream_ids.pop()


def run(origin, certificate, protocol, model, mode):
    key = os.environ["RELAY_TEST_SDK_KEY"]
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    tls.load_verify_locations(cafile=certificate)
    transport = dict(verify=tls, trust_env=False, follow_redirects=False, timeout=8.0)
    with httpx2.Client(**transport) as http:
        headers = {"Authorization": f"Bearer {key}"}
        if mode == "complete":
            models = http.get(f"{origin}/v1/models", headers=headers).raise_for_status().json()["data"]
            entry = next(item for item in models if item["id"] == model)
            assert entry["wire_api"] == protocol
            assert entry["count_tokens"] is True

        call, charge, output = {
            "messages": (messages, "21", "2"),
            "gemini": (gemini, "41", "6"),
        }[protocol]
        with httpx2.Client(**transport) as sdk_http:
            ids = call(sdk_http, origin, key, model, mode)
        assert len(ids) == len(set(ids))
        for request_id in ids:
            url = f"{origin}/api/hosted/v1/requests/{UUID(request_id)}/status"
            receipt = http.get(url, headers=headers).raise_for_status().json()["data"]
            if mode == "interrupt":
                assert receipt["execution"] == "uncertain"
                assert receipt["accounting"] == "pending"
                assert receipt["charge_micro_usd"] is None
                continue
            assert receipt["execution"] == "completed"
            assert receipt["basis"] == "provider_final"
            assert receipt["charge_micro_usd"] == charge
            assert receipt["input_tokens"] == "8"
            assert receipt["cached_tokens"] == "5"
            assert receipt["output_tokens"] == output


if __name__ == "__main__":
    port, certificate, protocol, model, mode = sys.argv[1:]
    assert mode in ("complete", "interrupt")
    run(f"https://localhost:{int(port)}", certificate, protocol, model, mode)
