# VIx-dev

**VIx-dev é um port baseado no VIctory, nas versões para NVIDIA e AMD**, ajustado para
placas AMD e PCs modestos (8 GB de VRAM, 16 GB de RAM). Ele roda no Windows, sem emular
a CPU, o executável de Xbox Series do GTA VI a partir do dump do **seu próprio** jogo.

> O projeto é experimental: ainda **não** é jogável com conforto. O que funciona, o que
> falha e os números medidos estão abaixo. Última atualização: **30/11/2026**.

## Créditos: em que o VIx-dev se baseia

Quase todo o código deste repositório foi escrito por outras pessoas. O VIx-dev só existe
por causa delas; o que este port acrescenta está em
[O que este port mudou](#o-que-este-port-mudou).

| Projeto | Papel aqui |
|---|---|
| **[Marvisak/VIctory](https://github.com/Marvisak/VIctory)** | **o projeto original**, de onde tudo parte |
| **[trustno1-coder/VIctory-NVIDIA](https://github.com/trustno1-coder/VIctory-NVIDIA)** | **a base direta** deste código (a partir de `41adb551`) |
| [readmet3xt-lab/foxhound](https://github.com/readmet3xt-lab/foxhound) | versão afinada em AMD, sobre a qual a VIctory-NVIDIA foi construída |
| avatarmanz/VIctory-7900XTX e Belobug/VIctory-Belobug-AMD | versões AMD cujo código está na base (não encontrei os repositórios em 30/11/2026) |
| [skornuta/victory-memory-stack](https://github.com/skornuta/victory-memory-stack) | despejo de texturas e economia de memória |
| fxceless, [BlueCatsz](https://github.com/BlueCatsz/VIctory), TaynanGT, ItsMK1 e muitos outros | partes da base; o histórico do git e os comentários do código dizem o quê |
| [xcl-dev/xcl](https://github.com/xcl-dev/xcl) | consultado como referência; nenhum código veio de lá |

O histórico de commits dos autores foi mantido. A licença é a [GPL-3.0](LICENSE), a mesma
do VIctory e da VIctory-NVIDIA. Quem redistribuir precisa manter a licença e os créditos.

O nome do projeto mudou, mas o programa continua se chamando `victory.exe`, e as opções,
`VICTORY_*`. O README da base está em
[docs/README-victory-nvidia.md](docs/README-victory-nvidia.md).

**Este repositório não contém nada do jogo**: nem executável, nem texturas, nem shaders,
nem capturas de tela ([regra](docs/asset-policy.md)). Não peça nem envie esses arquivos.
O projeto não tem relação com a Rockstar Games, a Take-Two, a Microsoft, a AMD ou a NVIDIA.

**Conteúdo:** [Meu PC](#meu-pc) · [Como está rodando](#como-está-rodando) ·
[Como rodar](#como-rodar) · [Testes](#testes) · [Falhas conhecidas](#falhas-conhecidas) ·
[Em outras máquinas](#em-outras-máquinas) · [O que este port mudou](#o-que-este-port-mudou) ·
[Para colaborar](#para-colaborar) · [Registro de avanços](#registro-de-avanços)

---

## Meu PC

Todos os números deste README foram medidos nesta máquina.

| Peça | Modelo |
|---|---|
| Processador | AMD Ryzen 5 5600GT (6 núcleos, 12 threads) |
| Placa de vídeo | AMD Radeon RX 7600, 8 GB, em PCIe 3.0 x8 (limite do processador) |
| Driver de vídeo | 32.0.32029.2010 |
| Memória | 16 GB DDR4-3200 (2 × 8 GB A-DATA) |
| Placa-mãe | Gigabyte B550M AORUS ELITE |
| Armazenamento | SSD NVMe Kingston NV3 1 TB |
| Monitor | 1920 × 1080, 144 Hz |
| Sistema | Windows 11 Pro, compilação 26300, arquivo de paginação de 32 GB |

## Como está rodando

Perfil **Series S**, cena a 1280 × 720 ampliada para a tela, ray tracing desligado.

| Trecho | Modo estável (padrão) | Modo rápido (`-Rapido`) |
|---|---|---|
| Menus e telas iniciais | 45 a 60 fps ou mais | 45 a 60 fps ou mais |
| Cutscene de abertura | 2 a 10 fps | 4 a 14 fps |
| Cela (prólogo), parado na janela | 11 a 12 fps | **14 a 15 fps** |
| Prisão, andando | não medido à parte | 11 a 17 fps |
| Mundo aberto | **não testado** | **não testado** |
| Trava na abertura | **0 de 17** partidas | cerca de 4 em 10 |

Consumo na cela, no modo rápido: VRAM 6,9 GB (o Windows oferece ~6,6), memória
compartilhada com a placa 4,5 GB (limite de 7,4), RAM do PC 14 de 16 GB, CPU ~80%,
GPU ~75 a 85%. No modo estável a memória compartilhada fica em ~4,9 GB.

Para comparar: o primeiro código que usei neste PC fazia ~1 a 2 fps na abertura e
4,3 fps na cela.

| Funciona | Com problemas | Não funciona ainda |
|---|---|---|
| Início, menus, vídeo com som | Texturas faltando (pele cinza, paredes pretas) | Ray tracing |
| Cutscene de abertura | Trava da placa na abertura (contornada) | Frame generation (a base só a tem com DLSS) |
| Prólogo: cela e prisão, com controle do personagem | Queda de memória ao pular cutscenes | |
| Mouse, teclado e controle | Modelos em baixa definição logo após cortes | |
| Painel de consumo na tela | | |

## Como rodar

### Você precisa de

- Windows 11 (no Windows 10, veja o [README da base](docs/README-victory-nvidia.md)).
- Uma placa com DirectX 12 e shader model 6.6. Os ajustes daqui foram feitos para 8 GB de VRAM.
- 16 GB de RAM **e arquivo de paginação**: no meu PC, 32 GB. Sem ele o jogo fecha ao carregar o mundo.
- SSD, com ~20 GB livres fora o jogo. O driver da AMD guarda ~7 GB de shaders em
  `%LOCALAPPDATA%\AMD\DxcCache`, no disco C.
- O dump do **seu** jogo, versão Xbox Series 1.0.2.1, com `game_scarlett_master.exe`.
- [Rust](https://rustup.rs) e as
  [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/)
  com "Desenvolvimento para desktop com C++".

### 1. Baixar e compilar

```powershell
git clone https://github.com/arthurmartinssw/VIx-dev
cd VIx-dev
cargo build --release --locked -p victory
```

### 2. Preparar shaders e pipelines (uma vez por versão ou driver)

```powershell
powershell -ExecutionPolicy Bypass -File scripts\play-vix.ps1 -Game 'D:\dump\game_scarlett_master.exe' -Data 'D:\vix-data' -Preparar
```

Troque `D:\dump` pela pasta do seu jogo e `D:\vix-data` por uma pasta **fora** do
repositório (shaders, saves e logs ficam nela).

Faça **duas vezes**: a primeira traduz os shaders. Depois abra o jogo (passo 3), deixe
carregar até o mundo e feche: é aí que ele informa os pipelines que usa. A segunda
preparação os compila; aqui foram 88.560. Parou no meio? Rode de novo: ele continua.

### 3. Jogar

```powershell
powershell -ExecutionPolicy Bypass -File scripts\play-vix.ps1 -Game 'D:\dump\game_scarlett_master.exe' -Data 'D:\vix-data'
```

| Opção | O que faz |
|---|---|
| (nenhuma) | modo estável, mouse e teclado |
| `-Rapido` | ~3 fps a mais, mas a placa pode travar na abertura |
| `-Controle` | só controle |
| `-Build` | recompila antes |

Não mova o `victory.exe` depois de preparar: segundo a base, o driver guarda os
pipelines pelo caminho do programa.

### Teclas

| Tecla | Botão | | Tecla | Botão |
|---|---|---|---|---|
| W A S D | andar | | Mouse | câmera |
| Shift, Enter | A | | Botão direito / esquerdo | LT (mirar) / RT (atirar) |
| R, Backspace | B | | Botão do meio, H | clique do analógico direito |
| Espaço, X | X | | Ctrl, G | clique do analógico esquerdo |
| F, Y | Y | | Q / E | LB / RB |
| Esc | Menu | | Tab, V | View |
| Setas | direcional | | F9 | solta ou prende o mouse |
| F1 | ajustes | | `[` e `]` | velocidade do mouse |

### Painel

No canto superior esquerdo: `FPS 14.2  CPU 80%  GPU 85%  VRAM 6.9/6.6  RAM 14.0/16`.
A VRAM é a usada pelo jogo e a que o Windows oferece a ele; passar do limite derruba o
fps. Desligue pelo F1.

## Testes

Testes automáticos (`cargo test`), em 30/11/2026:

| Módulo | Resultado |
|---|---|
| `victory-gpu` (em uma thread) | 924 passam, 1 falha (`every_switch_of_the_translator_is_in_the_key`, que já falha na base) |
| Demais módulos (`victory-hle`, `victory-core`, `victory-game`, `victory`) | nenhuma falha, na noite de 29/11 |
| `cargo xtask policy` | acusa 1 arquivo, `heap_sites/frame_users.rs`, que vem da base e não foi alterado |

Partidas automáticas: o jogo abre, pula as cutscenes com Enter e fecha sozinho, quase
sempre após 2min15.

| Configuração | Partidas | Travaram |
|---|---|---|
| Modo estável (`VICTORY_SPARE_OPEN=1` e a versão anterior dele) | 17 | **0** |
| Sem ele, em várias configurações | 31 | **13** |
| Com despejo de texturas (`VICTORY_SAMPLED_EVICT=1`) | 7 | 4, e 1 ficou sem memória |

O modo estável anda mais devagar, então parte das 17 partidas pode ter chegado a um ponto
anterior ao das outras. Nele, 4 ou 5 partidas limpas não provam nada: com a taxa medida,
várias correções pareceram boas por sorte. Use pelo menos 8.

## Falhas conhecidas

1. **A placa trava na abertura** (`0x887A0006`), entre ~1min25 e 2min15, sobretudo ao pular
   cutscenes. A placa lê memória já liberada, quase sempre a memória temporária das listas.
   A causa exata **não é conhecida**; depende do tempo entre o envio e a execução. O modo
   estável a evita nos testes. Já descartados, cada um com a trava repetida: texturas de
   4 KiB, liberar memória mais tarde, folga no fim dos blocos, desenho indireto sem lote,
   alocadores sem compartilhamento, e desligar `JOIN_PARTS`, `RELAY_COPY`,
   `PRELUDE_UPLOADS`, `UPLOAD_AHEAD`, `WIDE_BACK` e `JOIN_COPIES`.
2. **Texturas faltando**: pele cinza, braços brancos, paredes pretas. Não são shaders
   errados, e sim texturas que não couberam nos 8 GB. O despejo das não usadas resolve a
   imagem (a placa fica dentro do limite), mas travou em 4 de 7 partidas; por isso está
   desligado. Falta testá-lo com o modo estável.
3. **Estouro ao pular cutscene**: a memória da placa passou do limite (7,9 GB, e a
   compartilhada foi de 2,7 a 7,0 GB em 5 s) e o Windows reiniciou a placa (`0x887A0007`).
   Ocorreu uma vez, gravando com o OBS. Não corrigido.
4. **Luz diferente do console**: o ray tracing está desligado e há um substituto simples.
5. **Processador no limite**: a placa espera ~25% do tempo. Na abertura, quem limita é a CPU.
6. **540p com FSR** (`VICTORY_PC_FSR=1` e `VICTORY_DLSS_MODE=performance`): a imagem sai
   correta, mas o ganho de fps ainda não foi medido. Precisa da DLL da AMD.

## Em outras máquinas

Nada disto foi testado fora do [meu PC](#meu-pc): são os caminhos que eu tentaria. As
opções são variáveis de ambiente; os valores daqui estão em
[scripts/vix-env.ps1](scripts/vix-env.ps1), comentados por motivo.

| Sua máquina | O que mudar em `vix-env.ps1` |
|---|---|
| AMD com 12 GB de VRAM ou mais | `TEXTURE_ROOM_PERCENT` em 80 a 90; `POOL_SMALL` e `LEVELS_ON_DEMAND` em `0` |
| 32 GB de RAM ou mais | tire `WINDOW_KB`, `WINDOW_TAILS`, `SUBMIT_DEPTH` e `STAGING_MB` |
| NVIDIA RTX | comece pelo [README da base](docs/README-victory-nvidia.md): ela foi feita para essas placas e tem DLSS |
| Mais de uma placa | `$env:VICTORY_ADAPTER = 'RX 7600'` (parte do nome) antes de abrir |
| Menos de 8 GB de VRAM | `TEXTURE_ROOM_PERCENT` em 50, e espere texturas faltando |

| Sintoma | Provável causa | Tente |
|---|---|---|
| Fecha ao entrar no mundo com `0x8007000E` | memória compartilhada esgotada (metade da RAM) | arquivo de paginação de 32 GB; feche navegador e gravador; `WINDOW_KB` menor (`128`) |
| `0x887A0006` na abertura | falha 1 | use o modo estável (sem `-Rapido`) e abra de novo |
| `0x887A0007`, ou fps caindo para 3 a 4 de repente | VRAM acima do limite (veja o painel) | `TEXTURE_ROOM_PERCENT` menor (`58`); feche programas que usam a placa |
| Pele cinza, paredes pretas | texturas sem espaço | feche programas que usam VRAM; se sobra VRAM no painel, `TEXTURE_ROOM_PERCENT` maior |
| Engasgos fortes a cada lugar novo | pipelines ainda não feitos | `-Preparar` de novo, com o jogo fechado |
| `-Preparar` mostra `0xc0000005` | o compilador da AMD quebra com mais de um processo | deixe `--jobs 1`, como está no script; repita com `VICTORY_WARM_BAD=0` |
| Mouse não vira a câmera | aberto com `-Controle`, ou cursor solto | abra sem `-Controle`; clique na janela; F9 |
| Disco C enchendo | cache do driver | libere espaço; ele passa de 7 GB |
| Tela preta no Windows 10 | DirectX sem shader model 6.6 | `victory.exe get-d3d12` ([README da base](docs/README-victory-nvidia.md)) |

Mais respostas: [docs/troubleshooting.md](docs/troubleshooting.md) e
[docs/windows-memory.md](docs/windows-memory.md).

**Para relatar um problema**, envie o `play.log` da pasta de `-Data`, suas peças, a versão
do Windows e do driver, e em que cena aconteceu. O log pode conter caminhos do seu PC:
confira antes. Não envie arquivos do jogo.

## O que este port mudou

Sobre a base VIctory-NVIDIA:

- **Memória compartilhada**: alocadores de comandos só enquanto uma lista os usa, e
  compartilhados em PCs de até 24 GB de RAM. Antes ocupavam 1,1 a 1,6 GB e o jogo fechava
  ao entrar no mundo.
- **Áreas de envio de texturas** limitadas em PCs com pouca RAM.
- **Detector de texturas em uso** corrigido: em fps baixo achava que nenhuma era usada.
- **Listas do jogo** à espera ficam fechadas: 22 ms por quadro a menos na thread que envia
  (o modo estável abre mão disso).
- **Painel** de FPS, CPU, GPU, VRAM e RAM.
- **Teclas** no padrão de PC, e toques rápidos que não se perdem com fps baixo.
- **FSR da AMD** em qualquer escala também no perfil Series S.
- **Diagnóstico**: endereço lido e listas paradas quando a placa trava, em toda compilação,
  e um censo de memória da placa (`VICTORY_ALLOC_CENSUS=1`).

## Para colaborar

| Branch | O que tem |
|---|---|
| **`shared-memory-16gb`** | o código do VIx-dev (o principal): parta daqui |
| `windows10-agility-sdk` | o código anterior deste port, sobre o VIctory original; parado |
| `main` | o VIctory original, sem mudanças nossas; só referência |

1. Compile e prepare como em [Como rodar](#como-rodar) e leia o [AGENTS.md](AGENTS.md), que
   explica a organização do código.
2. Trabalhe em um branch seu e abra um pull request para `shared-memory-16gb`.
3. Antes de enviar:

   ```powershell
   cargo test -p victory-gpu --lib --locked -- --test-threads=1
   ```

   O esperado é 1 falha, a que está em [Testes](#testes). Para os outros módulos:
   `cargo test --locked -p victory-hle` (e `victory-core`, `victory-game`, `victory`).
4. Mudou desempenho ou estabilidade? Diga a máquina, a cena, quantas partidas e o antes e
   depois, e atualize este README (seções e registro de avanços).
5. Nunca envie nada do jogo, nem capturas: é a [regra número um](docs/asset-policy.md).

**Onde mais preciso de ajuda:** a causa da trava na abertura
([falha 1](#falhas-conhecidas)), o despejo de texturas com o modo estável (falha 2), medir
o 540p com FSR (falha 6) e testar em outras placas AMD e no mundo aberto.

## Registro de avanços

Cada avanço entra aqui e atualiza as seções acima.

| Data | Avanço | Cela |
|---|---|---|
| 30/11/2026 | Código do VIx-dev vira o principal do repositório; créditos e guia para colaborar | igual |
| 30/11/2026 | Projeto passa a se chamar VIx-dev; README próprio; `scripts/play-vix.ps1` | igual |
| 30/11/2026 | Modo estável (0 travas em 17) e modo rápido com 22 ms a menos por quadro | 11–12 / 14–15 fps |
| 29/11/2026 | Painel de consumo, mouse e teclas, 88.560 de 88.561 pipelines preparados | 14–17 fps |
| 29/11/2026 | Base nova (VIctory-NVIDIA) com a memória corrigida para 16 GB de RAM | 15–17 fps |
| 29/11/2026 | Código anterior (branch `windows10-agility-sdk`) | 4,3 fps |
