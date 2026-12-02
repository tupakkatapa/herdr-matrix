# The audio.cpp server with Gradium Phonon only, on Vulkan and the CPU
{ lib
, stdenv
, fetchFromGitHub
, cmake
, ninja
, pkg-config
, vulkan-headers
, vulkan-loader
, glslang
, shaderc
}:
stdenv.mkDerivation (finalAttrs: {
  pname = "audio-cpp";
  version = "0.9.7";

  src = fetchFromGitHub {
    owner = "0xShug0";
    repo = "audio.cpp";
    rev = "v${finalAttrs.version}";
    hash = "sha256-F6ehz2H9/NmJaG9Y87S9wld4LWGuopvJWSNs2Tk3Fgs=";
  };

  nativeBuildInputs = [ cmake ninja pkg-config glslang shaderc ];
  buildInputs = [ vulkan-headers vulkan-loader ];

  cmakeFlags = [
    "-DCMAKE_BUILD_TYPE=Release"
    # The model specs go into the binary, not beside it
    "-DAUDIOCPP_DEPLOYMENT_BUILD=ON"
    "-DENGINE_ENABLE_VULKAN=ON"
    "-DENGINE_ENABLE_NATIVE_CPU=OFF"
    "-DAUDIOCPP_BUILD_NATIVE_MODEL_MANAGER=OFF"
    "-DAUDIOCPP_MODEL_SET=custom"
    "-DAUDIOCPP_MODELS=gradium_phonon"
  ];

  ninjaFlags = [ "audiocpp_server" ];

  installPhase = ''
    runHook preInstall
    install -Dm755 -t $out/bin bin/audiocpp_server
    runHook postInstall
  '';

  meta = {
    description = "Speech models in C++ on ggml, as an HTTP server";
    homepage = "https://github.com/0xShug0/audio.cpp";
    license = lib.licenses.asl20;
    mainProgram = "audiocpp_server";
    platforms = lib.platforms.linux;
  };
})
