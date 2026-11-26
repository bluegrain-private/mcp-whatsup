package dev.whatsup.auth;

import com.fasterxml.jackson.databind.DeserializationFeature;
import java.io.IOException;
import java.net.URI;
import org.keycloak.http.simple.SimpleHttp;
import org.keycloak.models.KeycloakSession;
import org.keycloak.protocol.oauth2.cimd.clientpolicy.executor.ClientIdMetadataDocumentExecutor;
import org.keycloak.protocol.oauth2.cimd.clientpolicy.executor.ClientIdMetadataDocumentExecutorFactoryProviderConfig;
import org.keycloak.protocol.oauth2.cimd.provider.ClientIdMetadataDocumentProvider;
import org.keycloak.representations.oidc.OIDCClientRepresentation;
import org.keycloak.services.clientpolicy.ClientPolicyException;
import org.keycloak.util.JsonSerialization;

/** Accepts extensible client metadata while retaining the upstream validation pipeline. */
public final class CompatibleCimdExecutor extends ClientIdMetadataDocumentExecutor {
    public CompatibleCimdExecutor(KeycloakSession session, ClientIdMetadataDocumentExecutorFactoryProviderConfig config) {
        super(session, config);
    }

    @Override public String getProviderId() { return CompatibleCimdExecutorFactory.ID; }

    public static OIDCClientRepresentation decodeMetadata(String json) throws IOException {
        // Only metadata parsing changes. Known fields, including redirect URIs and authentication
        // methods, still use Keycloak's typed representation and all subsequent validation.
        return JsonSerialization.mapper.readerFor(OIDCClientRepresentation.class)
            .without(DeserializationFeature.FAIL_ON_UNKNOWN_PROPERTIES).readValue(json);
    }

    @Override
    @SuppressWarnings("rawtypes")
    protected OIDCClientRepresentationWithCacheControl fetchClientMetadata(
        URI uri, boolean update, ClientIdMetadataDocumentProvider provider) throws ClientPolicyException {
        // The parent has already validated this client URL, its scheme and trusted domains.
        // Reuse its HTTP adapter, response bound, cache policy, and 304 behavior.
        try (var response = SimpleHttp.create(session)
            .withMaxConsumedResponseSize(providerConfig.getUpperLimitMetadataBytes())
            .doGet(uri.toString()).asResponse()) {
            int status = response.getStatus();
            if (status != 200 && !(update && status == 304)) {
                throw invalidClientIdMetadata(ERR_METADATA_FETCH_FAILED);
            }
            var cache = new ClientMetadataCacheControl(response.getFirstHeader("Cache-Control"),
                providerConfig.getMinCacheTime(), providerConfig.getMaxCacheTime());
            if (status == 304) {
                var client = session.getContext().getRealm().getClientByClientId(uri.toString());
                provider.setCacheExpiryTimeToClientMetadata(client, cache.getCacheExpiryTimeInSec());
                return null;
            }
            var metadata = decodeMetadata(response.asString());
            augmentClientOIDC(metadata);
            return new OIDCClientRepresentationWithCacheControl(metadata, cache);
        } catch (IOException error) {
            throw new ClientPolicyException("invalid_request", ERR_METADATA_FETCH_FAILED);
        }
    }
}
