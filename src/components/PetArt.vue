<script setup lang="ts">
defineProps<{ role: string }>()
</script>

<template>
  <!-- 小豆：蓝色水滴精灵（内置默认桌宠） -->
  <svg
    v-if="role === 'bean'"
    class="pet-art bean"
    viewBox="0 0 200 200"
    xmlns="http://www.w3.org/2000/svg"
    aria-hidden="true"
  >
    <defs>
      <linearGradient id="beanBody" x1="0" y1="0" x2="1" y2="1">
        <stop offset="0" stop-color="#6EA8FF" />
        <stop offset="0.55" stop-color="#5B7CFF" />
        <stop offset="1" stop-color="#7C5CFF" />
      </linearGradient>
      <linearGradient id="beanLeaf" x1="0" y1="0" x2="1" y2="1">
        <stop offset="0" stop-color="#6EE7B7" />
        <stop offset="1" stop-color="#10B981" />
      </linearGradient>
    </defs>
    <ellipse cx="100" cy="177" rx="50" ry="8" fill="#0F172A" opacity=".18" />
    <g class="sprout">
      <path d="M100 74 C100 58 100 48 100 38" stroke="#10B981" stroke-width="4" stroke-linecap="round" fill="none" />
      <path d="M100 52 C88 40 74 42 68 48 C78 58 92 58 100 52 Z" fill="url(#beanLeaf)" />
      <path d="M100 46 C112 34 126 36 132 42 C122 52 108 52 100 46 Z" fill="url(#beanLeaf)" />
    </g>
    <g class="bean-body">
      <ellipse cx="100" cy="122" rx="60" ry="52" fill="url(#beanBody)" />
      <ellipse cx="100" cy="140" rx="38" ry="26" fill="#FFFFFF" opacity=".18" />
      <ellipse cx="75" cy="96" rx="16" ry="9" transform="rotate(-28 75 96)" fill="#FFFFFF" opacity=".32" />
      <ellipse cx="55" cy="142" rx="11" ry="6" fill="#FF8FB1" opacity=".55" />
      <ellipse cx="145" cy="142" rx="11" ry="6" fill="#FF8FB1" opacity=".55" />
      <g class="eyes">
        <ellipse cx="81" cy="118" rx="9" ry="11" fill="#FFFFFF" />
        <circle cx="83" cy="120" r="5.5" fill="#1E2A5A" />
        <circle cx="81" cy="117" r="2" fill="#FFFFFF" />
        <ellipse cx="119" cy="118" rx="9" ry="11" fill="#FFFFFF" />
        <circle cx="121" cy="120" r="5.5" fill="#1E2A5A" />
        <circle cx="119" cy="117" r="2" fill="#FFFFFF" />
      </g>
      <path d="M92 136 Q100 144 108 136" stroke="#1E2A5A" stroke-width="3.2" stroke-linecap="round" fill="none" />
      <ellipse cx="82" cy="174" rx="13" ry="6.5" fill="#4F6BFF" />
      <ellipse cx="118" cy="174" rx="13" ry="6.5" fill="#4F6BFF" />
    </g>
    <path class="sparkle s1" d="M30 86 l3 8 8 3 -8 3 -3 8 -3 -8 -8 -3 8 -3 z" fill="#FDE68A" />
    <path class="sparkle s2" d="M168 74 l2.5 6 6 2.5 -6 2.5 -2.5 6 -2.5 -6 -6 -2.5 6 -2.5 z" fill="#BFDBFE" />
  </svg>

  <!-- 小橘猫 -->
  <svg
    v-else-if="role === 'cat'"
    class="pet-art cat"
    viewBox="0 0 200 200"
    xmlns="http://www.w3.org/2000/svg"
    aria-hidden="true"
  >
    <defs>
      <linearGradient id="catBody" x1="0" y1="0" x2="1" y2="1">
        <stop offset="0" stop-color="#FFC46B" />
        <stop offset="0.6" stop-color="#FF9E45" />
        <stop offset="1" stop-color="#F97316" />
      </linearGradient>
    </defs>
    <ellipse cx="100" cy="178" rx="52" ry="8" fill="#0F172A" opacity=".18" />
    <path
      class="cat-tail"
      d="M146 156 C182 154 190 122 172 106"
      stroke="#F97316"
      stroke-width="13"
      stroke-linecap="round"
      fill="none"
    />
    <g class="cat-body">
      <path d="M52 90 L62 42 L94 68 Z" fill="#FB923C" />
      <path d="M60 80 L65 54 L84 70 Z" fill="#FFD6D6" />
      <path d="M148 90 L138 42 L106 68 Z" fill="#FB923C" />
      <path d="M140 80 L135 54 L116 70 Z" fill="#FFD6D6" />
      <ellipse cx="100" cy="112" rx="58" ry="52" fill="url(#catBody)" />
      <path d="M88 70 Q90 82 92 88 M100 66 Q100 80 100 88 M112 70 Q110 82 108 88" stroke="#D96A1A" stroke-width="4" stroke-linecap="round" fill="none" opacity=".7" />
      <ellipse cx="100" cy="132" rx="32" ry="22" fill="#FFF4E3" />
      <ellipse cx="56" cy="130" rx="10" ry="6" fill="#FF8FA3" opacity=".5" />
      <ellipse cx="144" cy="130" rx="10" ry="6" fill="#FF8FA3" opacity=".5" />
      <g class="eyes">
        <ellipse cx="79" cy="108" rx="8" ry="10.5" fill="#3B2416" />
        <circle cx="77" cy="104" r="2.2" fill="#FFFFFF" />
        <ellipse cx="121" cy="108" rx="8" ry="10.5" fill="#3B2416" />
        <circle cx="119" cy="104" r="2.2" fill="#FFFFFF" />
      </g>
      <path d="M100 118 L93 123 Q100 129 107 123 Z" fill="#FF7A8A" />
      <path d="M100 128 Q94 136 88 132 M100 128 Q106 136 112 132" stroke="#7C3A12" stroke-width="2.6" stroke-linecap="round" fill="none" />
      <path d="M60 122 L34 117 M60 130 L34 132 M140 122 L166 117 M140 130 L166 132" stroke="#B45309" stroke-width="2" stroke-linecap="round" opacity=".55" />
      <ellipse cx="78" cy="170" rx="15" ry="8" fill="#FFF4E3" />
      <ellipse cx="122" cy="170" rx="15" ry="8" fill="#FFF4E3" />
      <path d="M72 168 v6 M78 168 v6 M84 168 v6 M116 168 v6 M122 168 v6 M128 168 v6" stroke="#F59E0B" stroke-width="2" stroke-linecap="round" opacity=".5" />
    </g>
  </svg>

  <!-- 小鲸鱼 -->
  <svg
    v-else
    class="pet-art whale"
    viewBox="0 0 200 200"
    xmlns="http://www.w3.org/2000/svg"
    aria-hidden="true"
  >
    <defs>
      <linearGradient id="whaleBody" x1="0" y1="0" x2="1" y2="1">
        <stop offset="0" stop-color="#8DD8FF" />
        <stop offset="0.55" stop-color="#4FA8FF" />
        <stop offset="1" stop-color="#3B6FF0" />
      </linearGradient>
    </defs>
    <ellipse cx="100" cy="178" rx="52" ry="8" fill="#0F172A" opacity=".18" />
    <g class="whale-spout">
      <path d="M104 86 C104 70 104 62 104 50" stroke="#60A5FA" stroke-width="4" stroke-linecap="round" fill="none" />
      <circle cx="92" cy="42" r="7" fill="#93C5FD" />
      <circle cx="104" cy="32" r="8" fill="#60A5FA" />
      <circle cx="117" cy="42" r="7" fill="#93C5FD" />
    </g>
    <path
      class="whale-tail"
      d="M150 132 C168 128 176 110 192 98 C184 114 188 134 168 148 C160 152 154 148 150 144 Z"
      fill="#3B6FF0"
    />
    <g class="whale-body">
      <ellipse cx="98" cy="126" rx="66" ry="46" fill="url(#whaleBody)" />
      <ellipse cx="86" cy="146" rx="45" ry="20" fill="#E6F6FF" opacity=".88" />
      <path d="M112 144 Q134 164 110 164 Q98 156 112 144 Z" fill="#2E5FE0" />
      <ellipse cx="54" cy="136" rx="10" ry="6" fill="#FF9CB8" opacity=".55" />
      <g class="eyes">
        <ellipse cx="72" cy="116" rx="8" ry="10" fill="#FFFFFF" />
        <circle cx="74" cy="118" r="5" fill="#16306B" />
        <circle cx="72" cy="115" r="1.8" fill="#FFFFFF" />
      </g>
      <path d="M58 142 Q66 148 74 142" stroke="#1E3A8A" stroke-width="3" stroke-linecap="round" fill="none" />
    </g>
    <path class="sparkle s1" d="M28 92 l2.5 6 6 2.5 -6 2.5 -2.5 6 -2.5 -6 -6 -2.5 6 -2.5 z" fill="#BAE6FD" />
    <path class="sparkle s2" d="M170 70 l2.2 5 5 2.2 -5 2.2 -2.2 5 -2.2 -5 -5 -2.2 5 -2.2 z" fill="#FDE68A" />
  </svg>
</template>

<style scoped>
.pet-art {
  display: block;
  width: 160px;
  height: 160px;
  overflow: visible;
  pointer-events: none;
  user-select: none;
  filter: drop-shadow(0 8px 12px rgba(15, 23, 42, 0.28));
}
.bean-body,
.cat-body,
.whale-body {
  transform-box: fill-box;
  transform-origin: 50% 100%;
  animation: petBob 3.4s ease-in-out infinite;
}
.cat-body {
  animation-delay: -0.6s;
}
.whale-body {
  animation-duration: 4s;
  animation-delay: -1.2s;
}
.eyes {
  transform-box: fill-box;
  transform-origin: center;
  animation: petBlink 4.6s infinite;
}
.cat-tail {
  transform-box: fill-box;
  transform-origin: 0% 100%;
  animation: catTail 2.6s ease-in-out infinite;
}
.whale-tail {
  transform-box: fill-box;
  transform-origin: 0% 55%;
  animation: whaleTail 2.4s ease-in-out infinite;
}
.sprout {
  transform-box: fill-box;
  transform-origin: 50% 100%;
  animation: sprout 3s ease-in-out infinite;
}
.whale-spout circle {
  transform-box: fill-box;
  transform-origin: center;
  animation: spout 1.9s ease-in-out infinite;
}
.whale-spout circle:nth-child(2) {
  animation-delay: 0.2s;
}
.whale-spout circle:nth-child(3) {
  animation-delay: 0.4s;
}
.whale-spout circle:nth-child(4) {
  animation-delay: 0.6s;
}
.sparkle {
  transform-box: fill-box;
  transform-origin: center;
  animation: twinkle 2.2s ease-in-out infinite;
}
.sparkle.s2 {
  animation-delay: 1.1s;
}
@keyframes petBob {
  0%,
  100% {
    transform: translateY(0) rotate(-1.2deg);
  }
  50% {
    transform: translateY(-5px) rotate(1.2deg);
  }
}
@keyframes petBlink {
  0%,
  90%,
  100% {
    transform: scaleY(1);
  }
  94%,
  96% {
    transform: scaleY(0.08);
  }
}
@keyframes catTail {
  0%,
  100% {
    transform: rotate(-4deg);
  }
  50% {
    transform: rotate(10deg);
  }
}
@keyframes whaleTail {
  0%,
  100% {
    transform: rotate(-5deg);
  }
  50% {
    transform: rotate(8deg);
  }
}
@keyframes sprout {
  0%,
  100% {
    transform: rotate(-3deg);
  }
  50% {
    transform: rotate(4deg);
  }
}
@keyframes spout {
  0%,
  100% {
    transform: translateY(0) scale(0.85);
    opacity: 0.55;
  }
  50% {
    transform: translateY(-6px) scale(1.05);
    opacity: 1;
  }
}
@keyframes twinkle {
  0%,
  100% {
    transform: scale(0.75);
    opacity: 0.45;
  }
  50% {
    transform: scale(1.1);
    opacity: 1;
  }
}
</style>