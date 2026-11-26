# Connect clients

Deploy the service with its public HTTPS origin first. The sole MCP endpoint is `https://<DOMAIN>/mcp`. Authenticate with the same Google identity as the console. New OAuth sessions create read-only grants; enable sending for a specific connection in Connections after authenticating with `wa:send` scope. Revoking an older session leaves a newly authorized session separate.

## Codex CLI and app

```sh
codex mcp add whatsup --url https://<DOMAIN>/mcp
codex mcp login whatsup
```

The CLI and app share MCP configuration on the same host. To exercise DCR specifically, use `codex mcp login whatsup --oauth-client-registration dcr`. The server advertises `wa:read` and `wa:send`; the console sending toggle remains off even if a token contains both. Configuration and registration behavior follow [OpenAI’s MCP documentation](https://learn.chatgpt.com/docs/extend/mcp).

## Claude Code

```sh
claude mcp add --transport http whatsup https://<DOMAIN>/mcp
```

Open `/mcp` in Claude Code and authenticate. See [Claude Code MCP documentation](https://code.claude.com/docs/en/mcp).

## Hosted Claude and desktop

Add a custom connector in Claude’s connector settings with the same `/mcp` URL. Google authorization opens the same private workspace. See [Claude custom connectors](https://support.claude.com/en/articles/11175166-get-started-with-custom-connectors-using-remote-mcp). Supported plans and workspace policies are controlled by the client provider. The Keycloak CIMD profile allows Claude’s metadata domain and loopback callbacks for its local clients.

## ChatGPT Cloud private plugin

`plugin/plugin.json` and `plugin/mcp.json` form the portable package. Render the actual origin before distributing it:

```sh
python3 scripts/render-plugin.py --url https://<DOMAIN> --output /tmp/whatsup-plugin
```

Use ChatGPT’s Plugins → Add custom MCP server, select Streamable HTTP, enter the HTTPS `/mcp` URL, and configure OAuth. Create the private plugin under the intended workspace. If using an existing registered app mapping, its real technical ID must come from that registration; none is fabricated in this repository. A local package alone does not prove a cloud installation. Follow the [official packaging guide](https://developers.openai.com/plugins/build/plugins) and [authentication guide](https://developers.openai.com/plugins/build/auth).

## Release matrix

Record client name/version, deployment revision, OAuth registration method, read result, read-only send rejection, explicit send grant, text/media acknowledgement, immediate revocation, refresh, and restart outcome in `docs/verification.md`. No authenticated client is marked passed merely because the local protocol tests pass.
